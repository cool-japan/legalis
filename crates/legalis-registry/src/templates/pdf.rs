//! PDF rendering of report lines through fop-render.
//!
//! Without a font the pages use the built-in Courier, whose fixed pitch makes
//! the line wrapping exact, and only printable ASCII can be written. With a
//! TrueType font every glyph is placed from the font's own advance widths.

use crate::error::{ServiceError, ServiceResult};
use fop_render::pdf::document::{PdfDocument, PdfPage};
use fop_render::{PdfBuiltinFont, SimpleDocumentBuilder};
use fop_types::Length;

const PAGE_WIDTH_MM: f32 = 210.0;
const PAGE_HEIGHT_MM: f32 = 297.0;
const MARGIN_MM: f32 = 20.0;
const LINE_MM: f32 = 5.0;
const SIZE_PT: f32 = 10.0;
const LINES_PER_PAGE: usize = 51;
/// Courier advances 0.6 em per character: 80 of them at 10 pt are 480 pt,
/// inside the 482 pt between the margins.
const COURIER_COLUMNS: usize = 80;
const PT_PER_MM: f32 = 72.0 / 25.4;

/// Renders `title` and `lines`, wrapped and paginated.
pub(super) fn render(title: &str, lines: &[String], font: Option<&[u8]>) -> ServiceResult<Vec<u8>> {
    let mut all = vec![title.to_string(), String::new()];
    all.extend_from_slice(lines);
    // A line break inside a value starts a new line of the page.
    let all: Vec<String> = all
        .iter()
        .flat_map(|line| line.split('\n'))
        .map(|line| line.trim_end_matches('\r').replace('\t', " "))
        .collect();
    match font {
        Some(font) => with_font(&all, font),
        None => builtin(title, &all),
    }
}

fn baseline_mm(line: usize) -> f32 {
    PAGE_HEIGHT_MM - MARGIN_MM - LINE_MM * line as f32
}

fn builtin(title: &str, lines: &[String]) -> ServiceResult<Vec<u8>> {
    if let Some(c) = lines
        .iter()
        .flat_map(|line| line.chars())
        .find(|c| !(' '..='~').contains(c))
    {
        return Err(ServiceError::not_configured(format!(
            "a PDF font (TemplateManager::set_pdf_font): the built-in fonts cannot print {c:?}"
        )));
    }
    let wrapped: Vec<String> = lines
        .iter()
        .flat_map(|line| {
            let chars: Vec<char> = line.chars().collect();
            if chars.is_empty() {
                return vec![String::new()];
            }
            chars
                .chunks(COURIER_COLUMNS)
                .map(|chunk| chunk.iter().collect())
                .collect()
        })
        .collect();
    let mut builder = SimpleDocumentBuilder::new(title);
    for (index, line) in wrapped.iter().enumerate() {
        if index > 0 && index % LINES_PER_PAGE == 0 {
            builder.new_page();
        }
        builder.text(
            line,
            SIZE_PT,
            MARGIN_MM,
            baseline_mm(index % LINES_PER_PAGE),
            PdfBuiltinFont::Courier,
        );
    }
    Ok(builder.save())
}

fn with_font(lines: &[String], data: &[u8]) -> ServiceResult<Vec<u8>> {
    let face = ttf_parser::Face::parse(data, 0)
        .map_err(|e| ServiceError::invalid(format!("PDF font: {e}")))?;
    if face.tables().glyf.is_none() {
        return Err(ServiceError::unsupported(
            "PDF fonts without TrueType outlines (CFF / OpenType-CFF)",
        ));
    }
    let em = f32::from(face.units_per_em());
    let advance = |c: char| -> ServiceResult<f32> {
        if u32::from(c) > 0xFFFF {
            return Err(ServiceError::unsupported(format!(
                "PDF text outside the Basic Multilingual Plane ({c:?})"
            )));
        }
        let glyph = face
            .glyph_index(c)
            .ok_or_else(|| ServiceError::invalid(format!("the PDF font has no glyph for {c:?}")))?;
        Ok(f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) / em * SIZE_PT)
    };

    // Wrap by measured width.
    let width_pt = (PAGE_WIDTH_MM - 2.0 * MARGIN_MM) * PT_PER_MM;
    let mut wrapped: Vec<Vec<(char, f32)>> = Vec::new();
    for line in lines {
        let mut row = Vec::new();
        let mut used = 0.0;
        for c in line.chars() {
            let step = advance(c)?;
            if used + step > width_pt && !row.is_empty() {
                wrapped.push(std::mem::take(&mut row));
                used = 0.0;
            }
            row.push((c, used));
            used += step;
        }
        wrapped.push(row);
    }

    let failed = |e: fop_render::FopError| ServiceError::invalid(format!("PDF: {e}"));
    let mut document = PdfDocument::new();
    let font = document.embed_font(data.to_vec()).map_err(failed)?;
    for page_lines in wrapped.chunks(LINES_PER_PAGE) {
        let mut page = PdfPage::new(
            Length::from_mm(f64::from(PAGE_WIDTH_MM)),
            Length::from_mm(f64::from(PAGE_HEIGHT_MM)),
        );
        for (index, row) in page_lines.iter().enumerate() {
            let y = Length::from_mm(f64::from(baseline_mm(index)));
            for &(c, offset) in row {
                let text = c.to_string();
                document.font_manager.record_text(font, &text);
                let x = Length::from_mm(f64::from(MARGIN_MM + offset / PT_PER_MM));
                page.add_text_with_font(&text, x, y, Length::from_pt(f64::from(SIZE_PT)), font);
            }
        }
        document.add_page(page);
    }
    document.to_bytes().map_err(failed)
}
