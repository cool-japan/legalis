//! PDF pages of a diff, through fop-render.
//!
//! Without a font the text is set in the built-in Helvetica, whose encoding is
//! the `StandardEncoding` of PDF (ISO 32000-1, annex D.2): ASCII and some
//! punctuation. With a TrueType font every glyph is placed from the advance
//! widths of the font.

use super::PdfConfig;
use crate::service_error::{ServiceError, ServiceResult};
use crate::{ChangeType, StatuteDiff};
use fop_render::pdf::document::{PdfDocument, PdfPage};
use fop_types::{Color, Length};

const PAGE_WIDTH: f64 = 595.0;
const PAGE_HEIGHT: f64 = 842.0;
const MARGIN: f64 = 56.0;
const LEADING: f64 = 1.4;

/// Advance widths of Helvetica for the characters 32 to 126, in thousandths of
/// the font size (Adobe font metrics).
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// The escaped form of a character in a string of a page, and its width.
fn helvetica(c: char) -> Option<(String, u16)> {
    let octal = |code: &str, width| Some((format!("\\{code}"), width));
    match c {
        // In StandardEncoding the codes 39 and 96 are the curved quotes.
        '\'' => octal("251", 191),
        '`' => octal("301", 333),
        '\u{2019}' => octal("047", 222),
        '\u{2018}' => octal("140", 222),
        '\u{201C}' => octal("252", 333),
        '\u{201D}' => octal("272", 333),
        '\u{2013}' => octal("261", 556),
        '\u{2014}' => octal("320", 1000),
        '\u{2026}' => octal("274", 1000),
        '\u{2022}' => octal("267", 350),
        '\u{A7}' => octal("247", 556),
        '\u{B6}' => octal("266", 537),
        '(' | ')' | '\\' => Some((format!("\\{c}"), HELVETICA[usize::from(c as u8 - b' ')])),
        ' '..='~' => Some((c.to_string(), HELVETICA[usize::from(c as u8 - b' ')])),
        _ => None,
    }
}

enum Face<'a> {
    Builtin,
    Embedded {
        face: Box<ttf_parser::Face<'a>>,
        index: usize,
    },
}

impl Face<'_> {
    /// The advance of a character, as a share of the font size.
    fn advance(&self, c: char) -> ServiceResult<f64> {
        match self {
            Self::Builtin => match helvetica(c) {
                Some((_, width)) => Ok(f64::from(width) / 1000.0),
                None => Err(ServiceError::not_configured(format!(
                    "font for the PDF: the built-in one cannot show {c:?}"
                ))),
            },
            Self::Embedded { face, .. } => {
                if u32::from(c) > 0xFFFF {
                    return Err(ServiceError::unsupported(
                        "PDF text outside of the Basic Multilingual Plane",
                    ));
                }
                let glyph = face.glyph_index(c).ok_or_else(|| {
                    ServiceError::invalid(format!("the font for the PDF has no glyph for {c:?}"))
                })?;
                let advance = face.glyph_hor_advance(glyph).unwrap_or(0);
                Ok(f64::from(advance) / f64::from(face.units_per_em()))
            }
        }
    }

    fn width(&self, text: &str, size: f64) -> ServiceResult<f64> {
        text.chars()
            .map(|c| self.advance(c))
            .sum::<ServiceResult<f64>>()
            .map(|width| width * size)
    }

    /// Breaks a line to a width, after a blank if there is one.
    fn wrap(&self, line: &str, size: f64, width: f64) -> ServiceResult<Vec<String>> {
        let mut rows = Vec::new();
        let mut row = String::new();
        let mut used = 0.0;
        for c in line.chars() {
            let step = self.advance(c)? * size;
            if used + step > width && !row.is_empty() && c != ' ' {
                let rest = match row.rfind(' ') {
                    Some(at) if !row[..at].trim().is_empty() => row.split_off(at + 1),
                    _ => String::new(),
                };
                used = self.width(&rest, size)?;
                rows.push(std::mem::replace(&mut row, rest));
            }
            row.push(c);
            used += step;
        }
        rows.push(row);
        Ok(rows)
    }
}

#[derive(Clone, Copy)]
struct Style {
    size: f64,
    indent: f64,
    background: Option<Color>,
    struck: bool,
}

const TEXT: Style = Style {
    size: 10.0,
    indent: 0.0,
    background: None,
    struck: false,
};

struct Layout<'a> {
    document: PdfDocument,
    face: Face<'a>,
    page: PdfPage,
    /// The upper edge of the next line, from the bottom of the page.
    top: f64,
}

fn new_page() -> PdfPage {
    PdfPage::new(Length::from_pt(PAGE_WIDTH), Length::from_pt(PAGE_HEIGHT))
}

impl Layout<'_> {
    fn paragraph(&mut self, text: &str, style: Style) -> ServiceResult<()> {
        let left = MARGIN + style.indent;
        let height = style.size * LEADING;
        let text = text.replace("\r\n", "\n").replace('\t', "    ");
        for line in text.split(['\n', '\r']) {
            let line: String = line
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            for row in self
                .face
                .wrap(&line, style.size, PAGE_WIDTH - MARGIN - left)?
            {
                if self.top - height < MARGIN {
                    let full = std::mem::replace(&mut self.page, new_page());
                    self.document.add_page(full);
                    self.top = PAGE_HEIGHT - MARGIN;
                }
                self.row(&row, left, style)?;
                self.top -= height;
            }
        }
        Ok(())
    }

    fn row(&mut self, text: &str, left: f64, style: Style) -> ServiceResult<()> {
        let height = style.size * LEADING;
        let baseline = self.top - style.size * 1.05;
        let width = self.face.width(text, style.size)?;
        if let Some(color) = style.background {
            self.page.add_background(
                Length::from_pt(left - 2.0),
                Length::from_pt(self.top - height),
                Length::from_pt(width + 4.0),
                Length::from_pt(height),
                color,
            );
            // The colour of the area is that of the text, too.
            self.page.content.extend_from_slice(b"0 g\n");
        }
        let y = Length::from_pt(baseline);
        let size = Length::from_pt(style.size);
        match &self.face {
            Face::Builtin => {
                let text: String = text
                    .chars()
                    .filter_map(|c| helvetica(c).map(|(code, _)| code))
                    .collect();
                self.page.add_text(&text, Length::from_pt(left), y, size);
            }
            Face::Embedded { index, .. } => {
                let mut x = left;
                for c in text.chars() {
                    let glyph = c.to_string();
                    self.document.font_manager.record_text(*index, &glyph);
                    self.page
                        .add_text_with_font(&glyph, Length::from_pt(x), y, size, *index);
                    x += self.face.advance(c)? * style.size;
                }
            }
        }
        if style.struck && !text.is_empty() {
            self.page.add_rule(
                Length::from_pt(left),
                Length::from_pt(baseline + style.size * 0.28),
                Length::from_pt(width),
                Length::from_pt(0.7),
                Color::BLACK,
                "solid",
            );
        }
        Ok(())
    }

    fn space(&mut self, points: f64) {
        self.top -= points;
    }
}

pub(super) fn render(
    diff: &StatuteDiff,
    config: &PdfConfig,
    font: Option<&[u8]>,
) -> ServiceResult<Vec<u8>> {
    let failed = |err: fop_render::FopError| ServiceError::invalid(format!("PDF: {err}"));
    let mut document = PdfDocument::new();
    let face = match font {
        None => Face::Builtin,
        Some(data) => {
            let face = ttf_parser::Face::parse(data, 0)
                .map_err(|err| ServiceError::invalid(format!("font for the PDF: {err}")))?;
            if face.tables().glyf.is_none() {
                return Err(ServiceError::unsupported(
                    "PDF fonts without TrueType outlines (OpenType with CFF)",
                ));
            }
            let index = document.embed_font(data.to_vec()).map_err(failed)?;
            Face::Embedded {
                face: Box::new(face),
                index,
            }
        }
    };
    let mut layout = Layout {
        document,
        face,
        page: new_page(),
        top: PAGE_HEIGHT - MARGIN,
    };
    let color = |(r, g, b): (u8, u8, u8)| config.syntax_highlighting.then(|| Color::rgb(r, g, b));
    let heading = |size| Style { size, ..TEXT };

    layout.paragraph(
        &format!("Changes to Statute: {}", diff.statute_id),
        heading(18.0),
    )?;
    if let Some(version) = &diff.version_info {
        let number =
            |version: Option<u32>| version.map_or_else(|| "N/A".to_string(), |v| v.to_string());
        layout.paragraph(
            &format!(
                "Version: {} to {}",
                number(version.old_version),
                number(version.new_version)
            ),
            TEXT,
        )?;
    }
    for change in &diff.changes {
        layout.space(10.0);
        let (kind, background) = match change.change_type {
            ChangeType::Added => ("added", config.addition_color),
            ChangeType::Removed => ("removed", config.deletion_color),
            ChangeType::Modified => ("modified", config.modification_color),
            ChangeType::Reordered => ("reordered", config.modification_color),
        };
        layout.paragraph(
            &format!("{} ({kind})", change.target),
            Style {
                size: 12.0,
                background: color(background),
                ..TEXT
            },
        )?;
        layout.paragraph(&change.description, TEXT)?;
        for (label, value, background, struck) in [
            ("Old:", &change.old_value, config.deletion_color, true),
            ("New:", &change.new_value, config.addition_color, false),
        ] {
            if let Some(value) = value {
                layout.space(2.0);
                layout.paragraph(label, TEXT)?;
                let style = Style {
                    indent: 12.0,
                    background: color(background),
                    struck,
                    ..TEXT
                };
                layout.paragraph(value, style)?;
            }
        }
    }
    layout.space(14.0);
    layout.paragraph("Impact Assessment", heading(14.0))?;
    let yes = |value: bool| if value { "yes" } else { "no" };
    layout.paragraph(
        &format!(
            "Severity: {:?}\nAffects eligibility: {}\nAffects outcome: {}\nDiscretion changed: {}",
            diff.impact.severity,
            yes(diff.impact.affects_eligibility),
            yes(diff.impact.affects_outcome),
            yes(diff.impact.discretion_changed)
        ),
        TEXT,
    )?;
    for note in &diff.impact.notes {
        layout.paragraph(&format!("- {note}"), TEXT)?;
    }
    let Layout {
        mut document, page, ..
    } = layout;
    document.add_page(page);
    // The title of the file. The library writes it as Latin text only.
    if diff.statute_id.chars().all(|c| (' '..='~').contains(&c)) {
        document.info.title = Some(format!("Changes to Statute: {}", diff.statute_id));
    }
    document.to_bytes().map_err(failed)
}
