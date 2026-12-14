//! Minimal in-crate SpreadsheetML (XLSX) writer.
//!
//! Produces a single-sheet workbook containing only inline strings, with the
//! first row rendered in bold. The package is assembled with
//! `oxiarc_archive`'s ZIP writer, so no C or banned archive crates are needed.

use crate::{AuditError, AuditResult};

/// Maximum number of characters Excel allows in one cell.
pub(crate) const MAX_CELL_CHARS: usize = 32_767;
/// Maximum number of rows in a worksheet.
pub(crate) const MAX_ROWS: usize = 1_048_576;
/// Maximum number of columns in a worksheet.
pub(crate) const MAX_COLS: usize = 16_384;

const CONTENT_TYPES: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
    "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
    "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    "<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>",
    "<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>",
    "<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
    "</Types>"
);

const ROOT_RELS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>",
    "</Relationships>"
);

const WORKBOOK: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" ",
    "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
    "<sheets><sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets>",
    "</workbook>"
);

const WORKBOOK_RELS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>",
    "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>",
    "</Relationships>"
);

/// Style 0 is the default; style 1 is bold (used for the header row).
const STYLES: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">",
    "<fonts count=\"2\">",
    "<font><sz val=\"11\"/><name val=\"Calibri\"/></font>",
    "<font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font>",
    "</fonts>",
    "<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>",
    "<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>",
    "<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>",
    "<cellXfs count=\"2\">",
    "<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>",
    "<xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/>",
    "</cellXfs>",
    "<cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles>",
    "</styleSheet>"
);

/// Appends `text` to `out` as the content of an ECMA-376 `ST_Xstring`
/// element, losslessly:
///
/// - XML markup characters are escaped as entities, CR as `&#13;` (a literal
///   CR would be normalised to LF by XML parsers);
/// - characters that XML 1.0 cannot carry (C0 controls other than tab/LF/CR,
///   U+FFFE, U+FFFF) are written as `_xHHHH_`, the escape Excel and
///   rust_xlsxwriter use and spreadsheet readers decode;
/// - a literal `_xHHHH_` sequence already in the data has its leading `_`
///   written as `_x005F_`, so readers do not decode it. The same applies to
///   `_xHHHH` followed by a character that is itself written as `_xHHHH_`,
///   whose escape would otherwise supply the closing `_`.
fn push_escaped(out: &mut String, text: &str) {
    for (idx, ch) in text.char_indices() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#13;"),
            '\t' | '\n' => out.push(ch),
            '_' if starts_escape_sequence(&text[idx..]) => out.push_str("_x005F_"),
            c if !needs_xstring_escape(c) => out.push(c),
            c => {
                // Only BMP code points reach this arm (C0 controls, U+FFFE,
                // U+FFFF), so four hex digits always suffice.
                out.push_str(&format!("_x{:04X}_", u32::from(c)));
            }
        }
    }
}

/// Whether `text` starts with `_xHHHH` (four hex digits, either case) that
/// a reader would decode once written: followed by a literal `_`, or by a
/// character that [`push_escaped`] writes as `_xHHHH_`.
fn starts_escape_sequence(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 7
        || bytes[0] != b'_'
        || bytes[1] != b'x'
        || !bytes[2..6].iter().all(u8::is_ascii_hexdigit)
    {
        return false;
    }
    // The first six bytes are ASCII, so index 6 is a char boundary.
    text[6..]
        .chars()
        .next()
        .is_some_and(|next| next == '_' || needs_xstring_escape(next))
}

/// Whether `c` is written as `_xHHHH_`: characters XML 1.0 cannot carry,
/// other than tab/LF/CR which are handled separately.
fn needs_xstring_escape(c: char) -> bool {
    !matches!(c, '\t' | '\n' | '\r') && !is_xml_char(c)
}

/// XML 1.0 `Char` production (excluding tab/LF/CR, handled by the caller).
fn is_xml_char(c: char) -> bool {
    matches!(c, '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn write_row(
    out: &mut String,
    row_number: usize,
    cells: &[String],
    style: Option<u8>,
) -> AuditResult<()> {
    out.push_str("<row r=\"");
    out.push_str(&row_number.to_string());
    out.push_str("\">");
    for (col, text) in cells.iter().enumerate() {
        // The limit applies to the cell text as a reader decodes it, not to
        // the `_xHHHH_` escapes in the XML (as in rust_xlsxwriter).
        if text.chars().count() > MAX_CELL_CHARS {
            return Err(AuditError::ExportError(format!(
                "XLSX cell at row {row_number}, column {} exceeds {MAX_CELL_CHARS} characters",
                col + 1
            )));
        }
        out.push_str("<c r=\"");
        out.push_str(&column_name(col));
        out.push_str(&row_number.to_string());
        out.push_str("\" t=\"inlineStr\"");
        if let Some(style_id) = style {
            out.push_str(" s=\"");
            out.push_str(&style_id.to_string());
            out.push('"');
        }
        out.push_str("><is><t xml:space=\"preserve\">");
        push_escaped(out, text);
        out.push_str("</t></is></c>");
    }
    out.push_str("</row>");
    Ok(())
}

fn build_sheet(header: &[String], rows: &[Vec<String>]) -> AuditResult<String> {
    let widest = rows
        .iter()
        .map(Vec::len)
        .chain([header.len()])
        .max()
        .unwrap_or(0);
    if widest > MAX_COLS {
        return Err(AuditError::ExportError(format!(
            "XLSX supports at most {MAX_COLS} columns, got {widest}"
        )));
    }
    if rows.len().saturating_add(1) > MAX_ROWS {
        return Err(AuditError::ExportError(format!(
            "XLSX supports at most {MAX_ROWS} rows, got {}",
            rows.len() + 1
        )));
    }
    let mut out = String::with_capacity(256 + rows.len() * widest * 40);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    out.push_str("<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>");
    write_row(&mut out, 1, header, Some(1))?;
    for (idx, row) in rows.iter().enumerate() {
        write_row(&mut out, idx + 2, row, None)?;
    }
    out.push_str("</sheetData></worksheet>");
    Ok(out)
}

fn zip_err(e: impl std::fmt::Display) -> AuditError {
    AuditError::ExportError(format!("XLSX packaging error: {e}"))
}

/// Builds an XLSX package from a header row and data rows.
///
/// All cells are written as strings. The header row is bold.
pub(crate) fn build_workbook(header: &[String], rows: &[Vec<String>]) -> AuditResult<Vec<u8>> {
    let sheet = build_sheet(header, rows)?;
    let mut writer = oxiarc_archive::zip::ZipWriter::new(Vec::new());
    for (name, data) in [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", STYLES),
        ("xl/worksheets/sheet1.xml", sheet.as_str()),
    ] {
        writer.add_file(name, data.as_bytes()).map_err(zip_err)?;
    }
    writer.finish().map_err(zip_err)?;
    writer.into_inner().map_err(zip_err)
}

/// Zero-based column index to spreadsheet letters (0 -> A, 26 -> AA).
pub(crate) fn column_name(index: usize) -> String {
    let mut n = index + 1;
    let mut letters = Vec::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        letters.push(b'A' + rem as u8);
        n = (n - 1) / 26;
    }
    letters.reverse();
    String::from_utf8_lossy(&letters).into_owned()
}

#[cfg(test)]
mod tests;
