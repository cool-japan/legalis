//! PDF files with annotations and form fields.

use super::read::{CATEGORY, SUBJECT};
use super::{PdfAnnotation, PdfFormField, PdfLegalDocument, PdfMetadata};
use crate::pdf_file::write::Writer;
use crate::pdf_file::{Dictionary, Object, Pdf, Reference, text};
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use std::collections::{BTreeMap, HashSet};

/// The last page that can be asked for: all before it are written as well.
const MAX_PAGE: usize = 10_000;
/// A4, in points.
const PAGE: (f64, f64) = (595.0, 842.0);
const MARGIN: f64 = 56.0;
/// The size of the text, and the width of every character of Courier.
const FONT_SIZE: f64 = 10.0;
const CHARACTER: f64 = 6.0;
const LINE: f64 = 12.0;
/// The height of an annotation or a field, where there is room.
const ROW: f64 = 72.0;
/// How many of those without a page are put on one.
const PER_PAGE: usize = 10;

const PRINT: i64 = 4;

fn reference(reference: Reference) -> Object {
    Object::Reference(reference)
}

fn string(text: &str) -> Object {
    Object::String(text::encode(text))
}

fn rectangle([left, bottom, right, top]: [f64; 4]) -> Object {
    Object::Array([left, bottom, right, top].map(Object::Real).to_vec())
}

fn color(rgb: [f64; 3]) -> Object {
    Object::Array(rgb.map(Object::Real).to_vec())
}

enum Item<'d> {
    Annotation(&'d PdfAnnotation),
    Field(&'d PdfFormField),
}

impl Item<'_> {
    fn page(&self) -> i32 {
        match self {
            Self::Annotation(annotation) => annotation.page,
            Self::Field(field) => field.page,
        }
    }
}

pub(super) fn file(doc: &PdfLegalDocument) -> InteropResult<(Vec<u8>, ConversionReport)> {
    let mut maker = Maker {
        writer: Writer::new(),
        report: ConversionReport::new(LegalFormat::Legalis, LegalFormat::PdfLegal),
        font: None,
    };
    let annotations = doc.annotations.iter().map(Item::Annotation);
    let fields = doc.form_fields.iter().flatten().map(Item::Field);
    let mut pages: BTreeMap<usize, Vec<Item<'_>>> = BTreeMap::new();
    let mut others = Vec::new();
    for item in annotations.chain(fields) {
        match usize::try_from(item.page()) {
            Ok(page @ 1..=MAX_PAGE) => pages.entry(page).or_default().push(item),
            Ok(page @ 1..) => {
                return Err(InteropError::ValidationError(format!(
                    "page {page} of a PDF file; the last one is {MAX_PAGE}"
                )));
            }
            _ => others.push(item),
        }
    }
    let last = pages.last_key_value().map_or(0, |(page, _)| *page);
    for (n, item) in others.into_iter().enumerate() {
        let page = last + 1 + n / PER_PAGE;
        pages.entry(page).or_default().push(item);
    }
    let last = pages.last_key_value().map_or(1, |(page, _)| *page);

    let tree = maker.writer.reserve();
    let mut form = Form::default();
    let mut references = Vec::new();
    for number in 1..=last {
        let items = pages.remove(&number).unwrap_or_default();
        let title = if number == 1 {
            doc.metadata.title.as_str()
        } else {
            ""
        };
        references.push(maker.page(tree, title, &items, &mut form));
    }
    let kids = references.into_iter().map(reference).collect::<Vec<_>>();
    let count = Object::Integer(kids.len() as i64);
    maker.writer.set(
        tree,
        Object::Dictionary(Dictionary::of([
            ("Type", Object::name("Pages")),
            ("Count", count),
            ("Kids", Object::Array(kids)),
        ])),
    );
    let mut catalog = Dictionary::of([
        ("Type", Object::name("Catalog")),
        ("Pages", reference(tree)),
    ]);
    if let Some(form) = maker.form(form) {
        catalog.set("AcroForm", reference(form));
    }
    if doc.properties.is_some() {
        maker
            .report
            .add_warning("the properties of the document are not in the PDF file");
    }
    let root = maker.writer.add(catalog);
    let info = maker.info(&doc.metadata);
    Ok((maker.writer.file(root, info), maker.report))
}

/// `original` with the annotations of `doc` behind it.
pub(super) fn update(
    original: &[u8],
    doc: &PdfLegalDocument,
) -> InteropResult<(Vec<u8>, ConversionReport)> {
    let pdf = Pdf::open(original)?;
    let mut maker = Maker {
        writer: Writer::update(&pdf)?,
        report: ConversionReport::new(LegalFormat::Legalis, LegalFormat::PdfLegal),
        font: None,
    };
    let root = pdf.root();
    let form = pdf.dictionary(root.get("AcroForm"));
    let is_signed = pdf.integer(form.get("SigFlags")).unwrap_or(0) & 1 != 0;
    if is_signed || root.get("Perms").is_some() {
        maker
            .report
            .add_warning("the PDF file is signed; the new annotations are not covered by that");
    }
    for field in doc.form_fields.iter().flatten() {
        maker.report.add_unsupported(format!(
            "form field '{}' was not added to the PDF file",
            field.name
        ));
    }
    let pages = pdf.pages()?;
    let mut added: BTreeMap<usize, Vec<Object>> = BTreeMap::new();
    for annotation in &doc.annotations {
        let number = usize::try_from(annotation.page).unwrap_or(0).max(1);
        let Some((page, dictionary)) = pages.get(number - 1) else {
            return Err(InteropError::ValidationError(format!(
                "annotation '{}' is on page {number}; the PDF file has {}",
                annotation.id,
                pages.len()
            )));
        };
        let visible = dictionary
            .get("CropBox")
            .or_else(|| dictionary.get("MediaBox"));
        let corners: Vec<f64> = pdf
            .array(visible)
            .iter()
            .filter_map(|n| pdf.resolve(n).number())
            .collect();
        let [left, bottom, right, top] = <[f64; 4]>::try_from(corners)
            .map(|[a, b, c, d]| [a.min(c), b.min(d), a.max(c), b.max(d)])
            .unwrap_or([0.0, 0.0, PAGE.0, PAGE.1]);
        let new = added.entry(number - 1).or_default();
        // One below the other along the right edge, then the next column.
        let rows = (((top - bottom - 2.0 * LINE) / 24.0).floor().max(1.0)) as usize;
        let (column, row) = (new.len() / rows, new.len() % rows);
        let width = 20.0;
        let x = (right - width - 4.0 - column as f64 * 24.0).max(left);
        let y = top - LINE - (row + 1) as f64 * 24.0;
        let area = [x, y, x + width, y + 20.0];
        new.push(reference(maker.annotation(annotation, *page, area)));
    }
    for (n, new) in added {
        let Some((page, dictionary)) = pages.get(n) else {
            continue;
        };
        let mut all = pdf.array(dictionary.get("Annots"));
        all.extend(new);
        match dictionary.get("Annots").and_then(Object::reference) {
            Some(list) => maker.writer.set(list, Object::Array(all)),
            None => {
                let mut dictionary = dictionary.clone();
                dictionary.set("Annots", Object::Array(all));
                maker.writer.set(*page, Object::Dictionary(dictionary));
            }
        }
    }
    pdf.check_complete()?;
    Ok((maker.writer.append(&pdf), maker.report))
}

/// The fields of a form, by their names.
#[derive(Default)]
struct Form {
    fields: BTreeMap<String, Node>,
    names: HashSet<String>,
}

enum Node {
    Field(Reference),
    Group(BTreeMap<String, Node>),
}

struct Maker {
    writer: Writer,
    report: ConversionReport,
    font: Option<Reference>,
}

/// Characters of Courier in the encoding of the standard fonts; `None` for
/// one that they do not have.
fn drawable(c: char) -> Option<u8> {
    match c {
        ' '..='~' | '\u{a1}'..='\u{ac}' | '\u{ae}'..='\u{ff}' => u8::try_from(u32::from(c)).ok(),
        '\t' | '\u{a0}' => Some(b' '),
        '\u{20ac}' => Some(0x80),
        '\u{2026}' => Some(0x85),
        '\u{2018}' => Some(0x91),
        '\u{2019}' => Some(0x92),
        '\u{201c}' => Some(0x93),
        '\u{201d}' => Some(0x94),
        '\u{2022}' => Some(0x95),
        '\u{2013}' => Some(0x96),
        '\u{2014}' => Some(0x97),
        '\u{2122}' => Some(0x99),
        _ => None,
    }
}

/// The lines of `text` with at most `width` characters, broken at spaces
/// where there are some.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut length = 0;
        for word in paragraph.split_whitespace() {
            let word: Vec<char> = word.chars().collect();
            if length > 0 && length + 1 + word.len() > width {
                lines.push(std::mem::take(&mut line));
                length = 0;
            }
            if length > 0 {
                line.push(' ');
                length += 1;
            }
            for c in word {
                if length == width {
                    lines.push(std::mem::take(&mut line));
                    length = 0;
                }
                line.push(c);
                length += 1;
            }
        }
        lines.push(line);
    }
    lines
}

/// The operators that show `lines`, the first with its baseline at `y`.
fn show(lines: &[String], x: f64, y: f64, out: &mut Vec<u8>) {
    let start = format!("BT /F1 {FONT_SIZE} Tf {LINE} TL {x} {y} Td\n");
    out.extend_from_slice(start.as_bytes());
    for line in lines {
        let bytes = line.chars().filter_map(drawable).collect();
        Object::String(bytes).write(out);
        out.extend_from_slice(b" Tj T*\n");
    }
    out.extend_from_slice(b"ET\n");
}

impl Maker {
    /// The characters of `text` on the page; the others are reported.
    fn check_drawable(&mut self, text: &str, what: &str) {
        let missing: String = text
            .chars()
            .filter(|c| !c.is_control() && drawable(*c).is_none())
            .take(10)
            .collect();
        if !missing.is_empty() {
            self.report.add_warning(format!(
                "characters of {what} are not drawn on the PDF page: {missing}"
            ));
        }
    }

    fn font(&mut self) -> Reference {
        let writer = &mut self.writer;
        *self.font.get_or_insert_with(|| {
            writer.add(Dictionary::of([
                ("Type", Object::name("Font")),
                ("Subtype", Object::name("Type1")),
                ("BaseFont", Object::name("Courier")),
                ("Encoding", Object::name("WinAnsiEncoding")),
            ]))
        })
    }

    fn resources(&mut self) -> Object {
        let font = Dictionary::of([("F1", reference(self.font()))]);
        Object::Dictionary(Dictionary::of([("Font", Object::Dictionary(font))]))
    }

    fn page(
        &mut self,
        parent: Reference,
        title: &str,
        items: &[Item<'_>],
        form: &mut Form,
    ) -> Reference {
        let page = self.writer.reserve();
        let mut content = Vec::new();
        let mut top = PAGE.1 - MARGIN;
        let columns = |width: f64| (width / CHARACTER) as usize;
        if !title.is_empty() {
            self.check_drawable(title, "the title");
            let lines = wrap(title, columns(PAGE.0 - 2.0 * MARGIN));
            let lines = lines.get(..lines.len().min(3)).unwrap_or_default();
            show(lines, MARGIN, top - FONT_SIZE, &mut content);
            top -= LINE * (lines.len() + 1) as f64;
        }
        let height = ((top - MARGIN) / items.len().max(1) as f64).min(ROW);
        let mut annotations = Vec::new();
        for (n, item) in items.iter().enumerate() {
            let top = top - height * n as f64;
            let what = match item {
                Item::Annotation(annotation) => format!("annotation '{}'", annotation.id),
                Item::Field(field) => format!("form field '{}'", field.name),
            };
            let (text, x) = match item {
                Item::Annotation(annotation) => (annotation.content.as_str(), MARGIN + 28.0),
                Item::Field(field) => {
                    let label = field.description.as_deref().unwrap_or(&field.name);
                    (label, MARGIN + 180.0)
                }
            };
            self.check_drawable(text, &what);
            let mut lines = wrap(text, columns(PAGE.0 - MARGIN - x));
            let room = ((height - 4.0) / LINE).max(0.0) as usize;
            if lines.len() > room {
                lines.truncate(room);
                if let Some(last) = lines.last_mut() {
                    // The annotation has the whole text.
                    last.truncate(last.char_indices().nth(60).map_or(last.len(), |(n, _)| n));
                    last.push_str("...");
                }
            }
            show(&lines, x, top - FONT_SIZE, &mut content);
            match item {
                Item::Annotation(annotation) => {
                    let marked = lines.first().map_or(0, |line| line.chars().count());
                    let is_marked = MARKUP.contains(&annotation.annotation_type.as_str());
                    let area = if is_marked {
                        let right = x + (marked.max(1) as f64) * CHARACTER;
                        [x, top - FONT_SIZE - 2.0, right, top]
                    } else {
                        [MARGIN, top - 20.0, MARGIN + 20.0, top]
                    };
                    annotations.push(reference(self.annotation(annotation, page, area)));
                }
                Item::Field(field) => {
                    let field_height = (height - 4.0).clamp(4.0, 18.0);
                    let area = [MARGIN, top - field_height, MARGIN + 170.0, top];
                    let widget = self.field(field, page, area, form);
                    annotations.push(reference(widget));
                }
            }
        }
        let resources = self.resources();
        let content = self.writer.add_stream(Dictionary::default(), content);
        let mut dictionary = Dictionary::of([
            ("Type", Object::name("Page")),
            ("Parent", reference(parent)),
            ("MediaBox", rectangle([0.0, 0.0, PAGE.0, PAGE.1])),
            ("Resources", resources),
            ("Contents", reference(content)),
        ]);
        if !annotations.is_empty() {
            dictionary.set("Annots", Object::Array(annotations));
        }
        self.writer.set(page, Object::Dictionary(dictionary));
        page
    }

    /// An appearance: `content` in a box of this size.
    fn appearance(&mut self, [left, bottom, right, top]: [f64; 4], content: Vec<u8>) -> Reference {
        let dictionary = Dictionary::of([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Form")),
            ("BBox", rectangle([0.0, 0.0, right - left, top - bottom])),
            ("Resources", self.resources()),
        ]);
        self.writer.add_stream(dictionary, content)
    }

    fn date(&mut self, date: &str, what: &str) -> Option<Object> {
        if date.is_empty() {
            return None;
        }
        let written = text::date_from_iso(date);
        if written.is_none() {
            self.report
                .add_unsupported(format!("{what} is no date: '{date}'"));
        }
        written.map(|d| string(&d))
    }

    fn annotation(
        &mut self,
        annotation: &PdfAnnotation,
        page: Reference,
        area: [f64; 4],
    ) -> Reference {
        let mut subtype = annotation.annotation_type.as_str();
        if !(MARKUP.contains(&subtype) || ["Text", "FreeText", "Stamp"].contains(&subtype)) {
            self.report.add_unsupported(format!(
                "annotation '{}' of the type '{subtype}' is a text annotation in the PDF file",
                annotation.id
            ));
            subtype = "Text";
        }
        let mut dictionary = Dictionary::of([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name(subtype)),
            ("Rect", rectangle(area)),
            ("Contents", string(&annotation.content)),
            ("NM", string(&annotation.id)),
            ("P", reference(page)),
            ("F", Object::Integer(PRINT)),
            ("C", color([1.0, 0.85, 0.0])),
        ]);
        if !annotation.author.is_empty() {
            dictionary.set("T", string(&annotation.author));
        }
        // Viewers show the subject, and people can change it there.
        let subject = annotation.subject.as_ref();
        if let Some(subject) = subject.or(annotation.legal_category.as_ref()) {
            dictionary.set("Subj", string(subject));
            dictionary.set(SUBJECT, string(subject));
        }
        if let Some(category) = &annotation.legal_category {
            dictionary.set(CATEGORY, string(category));
        }
        let what = format!("the creation date of annotation '{}'", annotation.id);
        if let Some(date) = self.date(&annotation.created, &what) {
            dictionary.set("CreationDate", date);
        }
        let [left, bottom, right, top] = area;
        let (width, height) = (right - left, top - bottom);
        let mut content = Vec::new();
        match subtype {
            "Text" => dictionary.set("Name", Object::name("Comment")),
            "FreeText" | "Stamp" => {
                if subtype == "FreeText" {
                    dictionary.set("DA", string("0 g /F1 8 Tf"));
                } else {
                    dictionary.set("Name", Object::name("Approved"));
                }
                let frame = format!(
                    "1 1 0.8 rg 0.6 0.5 0 RG 0.5 0.5 {} {} re B\n0 g\n",
                    width - 1.0,
                    height - 1.0
                );
                content.extend_from_slice(frame.as_bytes());
                show(&["..".to_string()], 4.0, height / 2.0, &mut content);
            }
            _ => {
                let corners = [left, top, right, top, left, bottom, right, bottom];
                let corners = corners.map(Object::Real).to_vec();
                dictionary.set("QuadPoints", Object::Array(corners));
                let line = |y: f64| format!("1 0.6 0 RG 1 w 0 {y} m {width} {y} l S\n");
                let drawn = match subtype {
                    "Highlight" => {
                        // Under a highlight the text is still there.
                        let state = Dictionary::of([("BM", Object::name("Multiply"))]);
                        let state = Dictionary::of([("G0", Object::Dictionary(state))]);
                        dictionary.set("CA", Object::Real(1.0));
                        let form = Dictionary::of([
                            ("Type", Object::name("XObject")),
                            ("Subtype", Object::name("Form")),
                            ("BBox", rectangle([0.0, 0.0, width, height])),
                            (
                                "Resources",
                                Object::Dictionary(Dictionary::of([(
                                    "ExtGState",
                                    Object::Dictionary(state),
                                )])),
                            ),
                        ]);
                        let paint = format!("/G0 gs 1 0.95 0.3 rg 0 0 {width} {height} re f\n");
                        let form = self.writer.add_stream(form, paint.into_bytes());
                        let normal = Dictionary::of([("N", reference(form))]);
                        dictionary.set("AP", Object::Dictionary(normal));
                        String::new()
                    }
                    "StrikeOut" => line(height / 2.0),
                    _ => line(1.0),
                };
                content.extend_from_slice(drawn.as_bytes());
            }
        }
        if !content.is_empty() {
            let normal = self.appearance(area, content);
            let normal = Dictionary::of([("N", reference(normal))]);
            dictionary.set("AP", Object::Dictionary(normal));
        }
        self.writer.add(dictionary)
    }

    /// Adds a field, which is its own widget, and gives it a place in the
    /// tree of names.
    fn field(
        &mut self,
        field: &PdfFormField,
        page: Reference,
        area: [f64; 4],
        form: &mut Form,
    ) -> Reference {
        const REQUIRED: i64 = 1 << 1;
        const MULTILINE: i64 = 1 << 12;
        const RADIO: i64 = 1 << 15;
        const COMBO: i64 = 1 << 17;
        let (width, height) = (area[2] - area[0], area[3] - area[1]);
        let mut dictionary = Dictionary::of([
            ("Type", Object::name("Annot")),
            ("Subtype", Object::name("Widget")),
            ("Rect", rectangle(area)),
            ("P", reference(page)),
            ("F", Object::Integer(PRINT)),
            ("DA", string("/F1 10 Tf 0 g")),
        ]);
        if let Some(description) = &field.description {
            dictionary.set("TU", string(description));
        }
        let mut flags = if field.required { REQUIRED } else { 0 };
        let frame = |width: f64| {
            let (width, height) = (width - 1.0, height - 1.0);
            format!("0.4 G 0.5 0.5 {width} {height} re S\n0 g\n").into_bytes()
        };
        let mut drawn = frame(width);
        let baseline = (height - FONT_SIZE) / 2.0 + 2.0;
        let mut kind = match field.field_type.as_str() {
            "Text" => "Tx",
            "CheckBox" | "RadioButton" => "Btn",
            "Choice" => "Ch",
            "Signature" => "Sig",
            other => {
                self.report.add_unsupported(format!(
                    "form field '{}' of the type '{other}' is a text field in the PDF file",
                    field.name
                ));
                "Tx"
            }
        };
        let value = field.value.as_deref();
        if kind == "Btn" {
            // The value is the name of the state, which is no list of words.
            let state = value.filter(|v| !matches!(*v, "" | "Off" | "false"));
            let on = Object::Name(text::encode(state.unwrap_or("Yes")));
            let side = height.min(width);
            dictionary.set(
                "Rect",
                rectangle([area[0], area[1], area[0] + side, area[3]]),
            );
            let square = [0.0, 0.0, side, height];
            let off = self.appearance(square, frame(side));
            let mut mark = frame(side);
            show(&["X".to_string()], side / 2.0 - 3.0, baseline, &mut mark);
            let checked = self.appearance(square, mark);
            let Object::Name(on_name) = &on else {
                return page;
            };
            let mut states = Dictionary::of([("Off", reference(off))]);
            states.0.insert(on_name.clone(), reference(checked));
            let normal = Dictionary::of([("N", Object::Dictionary(states))]);
            dictionary.set("AP", Object::Dictionary(normal));
            let now = if state.is_some() {
                on
            } else {
                Object::name("Off")
            };
            if value.is_some() {
                dictionary.set("V", now.clone());
            }
            dictionary.set("AS", now);
            if field.field_type == "RadioButton" {
                flags |= RADIO;
            }
        } else {
            if kind == "Sig" {
                if value.is_some() {
                    self.report.add_unsupported(format!(
                        "the signature of form field '{}' is not in the PDF file",
                        field.name
                    ));
                }
            } else if let Some(value) = value {
                self.check_drawable(value, &format!("form field '{}'", field.name));
                dictionary.set("V", string(value));
                if kind == "Ch" {
                    dictionary.set("Opt", Object::Array(vec![string(value)]));
                    flags |= COMBO;
                }
                if value.contains('\n') {
                    flags |= MULTILINE;
                }
                let line = value.lines().next().unwrap_or_default().to_string();
                show(&[line], 3.0, baseline, &mut drawn);
            } else if kind == "Ch" {
                // Without choices nothing could ever be chosen.
                kind = "Tx";
                self.report.add_unsupported(format!(
                    "the choices of form field '{}' are not known; it is a text field",
                    field.name
                ));
            }
            let normal = self.appearance(area, drawn);
            let normal = Dictionary::of([("N", reference(normal))]);
            dictionary.set("AP", Object::Dictionary(normal));
        }
        dictionary.set("FT", Object::name(kind));
        if flags != 0 {
            dictionary.set("Ff", Object::Integer(flags));
        }
        let widget = self.writer.reserve();
        let name = form.insert(&field.name, widget);
        if name.join(".") != field.name {
            self.report.add_warning(format!(
                "form field '{}' is called '{}' in the PDF file",
                field.name,
                name.join(".")
            ));
        }
        dictionary.set("T", string(name.last().map_or("", String::as_str)));
        // The parent is not known before all fields are there.
        form.names.insert(name.join("."));
        self.writer.set(widget, Object::Dictionary(dictionary));
        widget
    }

    fn form(&mut self, form: Form) -> Option<Reference> {
        if form.fields.is_empty() {
            return None;
        }
        let fields = self.nodes(form.fields, None);
        let resources = self.resources();
        Some(self.writer.add(Dictionary::of([
            ("Fields", Object::Array(fields)),
            ("DR", resources),
            ("DA", string("/F1 10 Tf 0 g")),
        ])))
    }

    fn nodes(&mut self, nodes: BTreeMap<String, Node>, parent: Option<Reference>) -> Vec<Object> {
        let mut references = Vec::new();
        for (name, node) in nodes {
            references.push(reference(match node {
                Node::Field(field) => {
                    if let Some(parent) = parent {
                        self.writer.set_entry(field, "Parent", reference(parent));
                    }
                    field
                }
                Node::Group(nodes) => {
                    let group = self.writer.reserve();
                    let kids = self.nodes(nodes, Some(group));
                    let mut dictionary =
                        Dictionary::of([("T", string(&name)), ("Kids", Object::Array(kids))]);
                    if let Some(parent) = parent {
                        dictionary.set("Parent", reference(parent));
                    }
                    self.writer.set(group, Object::Dictionary(dictionary));
                    group
                }
            }));
        }
        references
    }

    fn info(&mut self, metadata: &PdfMetadata) -> Option<Reference> {
        let mut info = Dictionary::default();
        let keywords = metadata.keywords.as_ref().map(|k| k.join(", "));
        for (key, value) in [
            ("Title", metadata.title.as_str()),
            ("Author", &metadata.author),
            ("Subject", &metadata.subject),
            ("Keywords", keywords.as_deref().unwrap_or_default()),
        ] {
            if !value.is_empty() {
                info.set(key, string(value));
            }
        }
        for (key, date) in [
            ("CreationDate", &metadata.created),
            ("ModDate", &metadata.modified),
        ] {
            if let Some(date) = self.date(date, &format!("{key} of the document")) {
                info.set(key, date);
            }
        }
        (info != Dictionary::default()).then(|| self.writer.add(info))
    }
}

/// The annotations that mark a text.
const MARKUP: [&str; 4] = ["Highlight", "Underline", "StrikeOut", "Squiggly"];

/// Deepest nesting of names with dots.
const MAX_NAMES: usize = 32;

impl Form {
    /// Finds a place for a field; its name there, which is another one when
    /// `name` is taken or cannot be the name of a field.
    fn insert(&mut self, name: &str, field: Reference) -> Vec<String> {
        let path: Vec<String> = name.split('.').map(str::to_string).collect();
        if path.len() <= MAX_NAMES && path.iter().all(|p| !p.is_empty()) && self.put(&path, field) {
            return path;
        }
        let plain = name.replace('.', "_");
        let mut n = self.names.len() + 1;
        loop {
            let path = vec![format!("{plain}-{n}")];
            if self.put(&path, field) {
                return path;
            }
            n += 1;
        }
    }

    fn put(&mut self, path: &[String], field: Reference) -> bool {
        let Some((last, groups)) = path.split_last() else {
            return false;
        };
        let mut nodes = &mut self.fields;
        for group in groups {
            let node = nodes
                .entry(group.clone())
                .or_insert_with(|| Node::Group(BTreeMap::new()));
            let Node::Group(inner) = node else {
                return false;
            };
            nodes = inner;
        }
        if nodes.contains_key(last) {
            return false;
        }
        nodes.insert(last.clone(), Node::Field(field));
        true
    }
}
