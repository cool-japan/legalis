//! The annotations and form fields of a PDF file.

use super::{PdfAnnotation, PdfFormField, PdfLegalDocument, PdfMetadata, PdfProperties};
use crate::condition_expr::excerpt;
use crate::pdf_file::{Dictionary, Object, Pdf, Reference, text};
use crate::xml_tree;
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use std::collections::{HashMap, HashSet};

/// Most annotations and fields of a file.
const MAX_ITEMS: usize = 200_000;
/// Deepest nesting of form fields.
const MAX_DEPTH: usize = 64;

/// The value of a field that has a signature. Nothing is said about whether
/// it is valid.
const SIGNATURE: &str = "present, not verified";

/// The entries of an annotation that only this crate writes. (Names that
/// begin with `XX` are for everybody.) What a viewer shows has the last word:
/// a subject that was edited counts, not the category from before.
pub(super) const CATEGORY: &str = "XXLegalCategory";
pub(super) const SUBJECT: &str = "XXLegalSubject";

pub(super) fn document(file: &[u8]) -> InteropResult<(PdfLegalDocument, ConversionReport)> {
    let pdf = Pdf::open(file)?;
    let mut reader = Reader {
        report: ConversionReport::new(LegalFormat::PdfLegal, LegalFormat::Legalis),
        pages: HashMap::new(),
        annotations: Vec::new(),
        fields: Vec::new(),
        ids: HashSet::new(),
        pdf: &pdf,
    };
    if pdf.newest_is_damaged() {
        let note = "the PDF file is damaged; its objects were found by searching for them";
        reader.report.add_warning(note);
    }
    for (n, (_, page)) in pdf.pages()?.into_iter().enumerate() {
        reader.page(i32::try_from(n + 1).unwrap_or(i32::MAX), &page)?;
    }
    let form = pdf.dictionary(pdf.root().get("AcroForm"));
    reader.form(&form)?;
    let properties = reader.properties(&form);
    let metadata = reader.metadata();
    pdf.check_complete()?;
    let Reader {
        report,
        annotations,
        fields,
        ..
    } = reader;
    let document = PdfLegalDocument {
        metadata,
        annotations,
        form_fields: Some(fields).filter(|f| !f.is_empty()),
        properties,
    };
    Ok((document, report))
}

struct Reader<'p> {
    pdf: &'p Pdf<'p>,
    report: ConversionReport,
    /// The page of each form element that is on one.
    pages: HashMap<Reference, i32>,
    annotations: Vec<PdfAnnotation>,
    fields: Vec<PdfFormField>,
    ids: HashSet<String>,
}

/// What a field has from the fields around it.
#[derive(Clone, Default)]
struct Inherited {
    name: String,
    kind: Option<Object>,
    flags: i64,
    value: Option<Object>,
    depth: usize,
}

impl Reader<'_> {
    fn date(&self, object: Option<&Object>) -> Option<String> {
        let date = self.pdf.text(object)?;
        Some(text::date_to_iso(&date).unwrap_or(date)).filter(|d| !d.is_empty())
    }

    fn count(&self) -> InteropResult<()> {
        if self.annotations.len() + self.fields.len() > MAX_ITEMS {
            return Err(InteropError::ParseError(format!(
                "PDF: more than {MAX_ITEMS} annotations and form fields"
            )));
        }
        Ok(())
    }

    fn page(&mut self, page: i32, dictionary: &Dictionary) -> InteropResult<()> {
        for (n, item) in self.pdf.array(dictionary.get("Annots")).iter().enumerate() {
            self.count()?;
            let annotation = self.pdf.dictionary(Some(item));
            let subtype = match annotation.get("Subtype").map(|s| self.pdf.resolve(s)) {
                Some(Object::Name(name)) => String::from_utf8_lossy(&name).into_owned(),
                _ => continue,
            };
            match subtype.as_str() {
                // The form tells what the element is for.
                "Widget" => {
                    if let Some(reference) = item.reference() {
                        self.pages.entry(reference).or_insert(page);
                    }
                }
                // Neither has a text of its own.
                "Link" | "Popup" => {}
                _ => self.annotation(page, n + 1, subtype, &annotation),
            }
        }
        Ok(())
    }

    fn annotation(&mut self, page: i32, n: usize, subtype: String, annotation: &Dictionary) {
        let text = |key: &str| {
            let text = self.pdf.text(annotation.get(key))?;
            Some(text.trim().to_string()).filter(|t| !t.is_empty())
        };
        let stamp = || match annotation.get("Name") {
            Some(Object::Name(name)) if subtype == "Stamp" => {
                Some(String::from_utf8_lossy(name).into_owned())
            }
            _ => None,
        };
        let content = self.pdf.text(annotation.get("Contents"));
        let content = content.filter(|c| !c.trim().is_empty());
        let Some(content) = content.or_else(stamp) else {
            self.report.add_unsupported(format!(
                "PDF annotation without a text on page {page} ({subtype}) not converted"
            ));
            return;
        };
        if annotation.get("IRT").is_some() {
            self.report.add_unsupported(format!(
                "reply to a PDF annotation on page {page} not converted: {}",
                excerpt(&content)
            ));
            return;
        }
        let flags = self.pdf.integer(annotation.get("F")).unwrap_or(0);
        if flags & 0b10_0010 != 0 {
            self.report.add_warning(format!(
                "a PDF annotation on page {page} is hidden: {}",
                excerpt(&content)
            ));
        }
        let subject = text("Subj");
        let (category, before) = (text(CATEGORY), text(SUBJECT));
        let is_category = |s: &String| super::effect_type(Some(s)) != super::effect_type(None);
        let category = if subject == before && category.is_some() {
            category
        } else {
            subject.clone().filter(is_category)
        };
        // A name that is there twice is no name.
        let id = text("NM").filter(|id| !self.ids.contains(id));
        let id = id.unwrap_or_else(|| format!("annotation-{page}-{n}"));
        self.ids.insert(id.clone());
        self.annotations.push(PdfAnnotation {
            id,
            annotation_type: subtype,
            page,
            author: text("T").unwrap_or_default(),
            content,
            created: self
                .date(annotation.get("CreationDate"))
                .or_else(|| self.date(annotation.get("M")))
                .unwrap_or_default(),
            // The category was written as the subject for other viewers.
            subject: subject.filter(|s| Some(s) != category.as_ref()),
            legal_category: category,
        });
    }

    fn form(&mut self, form: &Dictionary) -> InteropResult<()> {
        if form.get("XFA").is_some() {
            self.report
                .add_unsupported("the XFA form of the PDF file is not converted");
        }
        let mut open: Vec<(Object, Inherited)> = self
            .pdf
            .array(form.get("Fields"))
            .into_iter()
            .rev()
            .map(|field| (field, Inherited::default()))
            .collect();
        let mut seen = HashSet::new();
        while let Some((node, mut inherited)) = open.pop() {
            self.count()?;
            let is_new = node.reference().is_none_or(|r| seen.insert(r));
            if !is_new || inherited.depth > MAX_DEPTH {
                self.report
                    .add_warning("a PDF form field is part of itself or there twice");
                continue;
            }
            let field = self.pdf.dictionary(Some(&node));
            if let Some(name) = self.pdf.text(field.get("T")) {
                let dot = if inherited.name.is_empty() { "" } else { "." };
                inherited.name = format!("{}{dot}{name}", inherited.name);
            }
            inherited.depth += 1;
            if let Some(kind) = field.get("FT") {
                inherited.kind = Some(self.pdf.resolve(kind));
            }
            if let Some(flags) = self.pdf.integer(field.get("Ff")) {
                inherited.flags = flags;
            }
            if let Some(value) = field.get("V") {
                inherited.value = Some(value.clone());
            }
            let kids = self.pdf.array(field.get("Kids"));
            // Kids without a name are where the field is shown.
            let is_field = |kid: &Object| self.pdf.dictionary(Some(kid)).get("T").is_some();
            let (fields, widgets): (Vec<_>, Vec<_>) = kids.into_iter().partition(is_field);
            if fields.is_empty() {
                let shown = widgets.iter().chain(std::iter::once(&node));
                let page = shown
                    .filter_map(Object::reference)
                    .find_map(|r| self.pages.get(&r).copied());
                self.field(&field, &inherited, page.unwrap_or(0));
            }
            let fields = fields.into_iter().rev();
            open.extend(fields.map(|kid| (kid, inherited.clone())));
        }
        Ok(())
    }

    fn field(&mut self, field: &Dictionary, inherited: &Inherited, page: i32) {
        const REQUIRED: i64 = 1 << 1;
        const RADIO: i64 = 1 << 15;
        const PUSH_BUTTON: i64 = 1 << 16;
        let flags = inherited.flags;
        let name = &inherited.name;
        let value = inherited.value.as_ref();
        let text = |object: &Object| match self.pdf.resolve(object) {
            Object::Name(name) => Some(text::decode(&name)),
            _ => self.pdf.text(Some(object)),
        };
        let (field_type, value) = match &inherited.kind {
            Some(Object::Name(kind)) => match kind.as_slice() {
                b"Tx" => ("Text", value.and_then(text)),
                b"Btn" if flags & PUSH_BUTTON != 0 => return,
                b"Btn" if flags & RADIO != 0 => ("RadioButton", value.and_then(text)),
                b"Btn" => ("CheckBox", value.and_then(text)),
                b"Ch" => {
                    let several = self.pdf.array(value);
                    let texts: Vec<String> = several.iter().filter_map(text).collect();
                    let several = (!texts.is_empty()).then(|| texts.join(", "));
                    ("Choice", several.or_else(|| value.and_then(text)))
                }
                b"Sig" => {
                    let is_signed = self.pdf.dictionary(value) != Dictionary::default();
                    if is_signed {
                        self.report.add_warning(format!(
                            "the signature in the PDF form field '{name}' was not verified"
                        ));
                    }
                    ("Signature", is_signed.then(|| SIGNATURE.to_string()))
                }
                _ => ("", None),
            },
            _ => ("", None),
        };
        if field_type.is_empty() || name.is_empty() {
            self.report.add_unsupported(format!(
                "PDF form field without a name or a known type not converted: '{name}'"
            ));
            return;
        }
        self.fields.push(PdfFormField {
            name: name.clone(),
            field_type: field_type.to_string(),
            value,
            required: flags & REQUIRED != 0,
            page,
            description: self.pdf.text(field.get("TU")).filter(|t| !t.is_empty()),
        });
    }

    /// What the file says about signatures.
    fn properties(&mut self, form: &Dictionary) -> Option<PdfProperties> {
        let permissions = self.pdf.dictionary(self.pdf.root().get("Perms"));
        if permissions.get("DocMDP").is_some() {
            self.report
                .add_warning("the certification of the PDF file was not verified");
        }
        let flags = self.pdf.integer(form.get("SigFlags")).unwrap_or(0);
        let mut signatures = self
            .fields
            .iter()
            .filter(|f| f.field_type == "Signature")
            .peekable();
        if flags & 1 != 0 && signatures.peek().is_none() {
            self.report
                .add_warning("the PDF file says that it is signed, but has no signature field");
        }
        signatures.peek()?;
        let is_open = signatures.any(|f| f.value.is_none());
        Some(PdfProperties {
            certified: None,
            requires_signature: Some(is_open),
            legal_status: None,
        })
    }

    fn metadata(&mut self) -> PdfMetadata {
        let info = self.pdf.dictionary(self.pdf.trailer().get("Info"));
        let text = |key| self.pdf.text(info.get(key)).filter(|t| !t.is_empty());
        let mut metadata = PdfMetadata {
            title: text("Title").unwrap_or_default(),
            author: text("Author").unwrap_or_default(),
            subject: text("Subject").unwrap_or_default(),
            keywords: text("Keywords").map(|k| keywords(&k)),
            created: self.date(info.get("CreationDate")).unwrap_or_default(),
            modified: self.date(info.get("ModDate")).unwrap_or_default(),
        };
        let Some(xmp) = self.pdf.stream(self.pdf.root().get("Metadata")) else {
            return metadata;
        };
        let Ok(xmp) = xml_tree::read(&text::decode_utf8(&xmp)) else {
            self.report
                .add_warning("the XMP metadata of the PDF file is not well-formed");
            return metadata;
        };
        // A property is an element or an attribute of `Description`.
        let property = |name: &str| {
            let element = xmp.find_all(&[name]).first().map(|e| e.text());
            let descriptions = xmp.find_all(&["Description"]);
            let attribute = || {
                let mut all = descriptions.iter();
                all.find_map(|d| d.attribute(name).map(str::to_string))
            };
            element.or_else(attribute).filter(|t| !t.is_empty())
        };
        for (field, name) in [
            (&mut metadata.title, "title"),
            (&mut metadata.author, "creator"),
            (&mut metadata.subject, "description"),
            (&mut metadata.created, "CreateDate"),
            (&mut metadata.modified, "ModifyDate"),
        ] {
            if field.is_empty() {
                *field = property(name).unwrap_or_default();
            }
        }
        if metadata.keywords.is_none() {
            metadata.keywords = property("Keywords").map(|k| keywords(&k));
        }
        metadata
    }
}

fn keywords(text: &str) -> Vec<String> {
    let words = text.split([',', ';']).map(str::trim);
    words.filter(|w| !w.is_empty()).map(String::from).collect()
}
