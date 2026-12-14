use super::*;
use oxiarc_archive::zip::ZipReader;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::io::Cursor;

fn read_parts(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut reader = ZipReader::new(Cursor::new(bytes.to_vec())).expect("zip opens");
    let entries: Vec<_> = reader.entries().to_vec();
    entries
        .iter()
        .map(|e| (e.name.clone(), reader.extract(e).expect("extract")))
        .collect()
}

fn part<'a>(parts: &'a [(String, Vec<u8>)], name: &str) -> &'a [u8] {
    parts
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, d)| d.as_slice())
        .unwrap_or_else(|| panic!("missing part {name}"))
}

fn assert_well_formed(data: &[u8]) {
    let text = std::str::from_utf8(data).expect("utf8");
    let mut reader = Reader::from_str(text);
    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => panic!("malformed XML: {e}\n{text}"),
        }
    }
}

/// Returns (cell reference, text, style) for every inline-string cell.
fn cells(sheet: &[u8]) -> Vec<(String, String, Option<String>)> {
    let text = std::str::from_utf8(sheet).expect("utf8");
    let mut reader = Reader::from_str(text);
    let mut out = Vec::new();
    let mut current: Option<(String, Option<String>)> = None;
    let mut in_t = false;
    let mut buf = String::new();
    loop {
        match reader.read_event().expect("xml") {
            Event::Start(e) if e.name().as_ref() == b"c" => {
                let mut r = String::new();
                let mut s = None;
                for a in e.attributes() {
                    let a = a.expect("attr");
                    let v = String::from_utf8_lossy(&a.value).into_owned();
                    match a.key.as_ref() {
                        b"r" => r = v,
                        b"s" => s = Some(v),
                        _ => {}
                    }
                }
                current = Some((r, s));
            }
            Event::Start(e) if e.name().as_ref() == b"t" => {
                in_t = true;
                buf.clear();
            }
            Event::Text(t) if in_t => buf.push_str(&t.decode().expect("decode")),
            Event::GeneralRef(r) if in_t => {
                if let Some(ch) = r.resolve_char_ref().expect("char ref") {
                    buf.push(ch);
                } else {
                    let name = r.decode().expect("ref name");
                    let value = quick_xml::escape::resolve_predefined_entity(&name)
                        .expect("predefined entity");
                    buf.push_str(value);
                }
            }
            Event::End(e) if e.name().as_ref() == b"t" => in_t = false,
            Event::End(e) if e.name().as_ref() == b"c" => {
                if let Some((r, s)) = current.take() {
                    out.push((r, buf.clone(), s));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    out
}

fn s(v: &str) -> String {
    v.to_string()
}

#[test]
fn package_has_expected_parts_and_is_well_formed() {
    let bytes = build_workbook(&[s("A"), s("B")], &[vec![s("1"), s("2")]]).expect("build");
    let parts = read_parts(&bytes);
    let names: Vec<&str> = parts.iter().map(|(n, _)| n.as_str()).collect();
    for expected in [
        "[Content_Types].xml",
        "_rels/.rels",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
        "xl/worksheets/sheet1.xml",
    ] {
        assert!(names.contains(&expected), "missing {expected}: {names:?}");
    }
    assert_eq!(names.len(), 6);
    assert_eq!(names[0], "[Content_Types].xml");
    for (_, data) in &parts {
        assert_well_formed(data);
    }
}

#[test]
fn header_is_bold_and_data_is_plain() {
    let bytes = build_workbook(&[s("ID"), s("Name")], &[vec![s("x"), s("y")]]).expect("build");
    let parts = read_parts(&bytes);
    let c = cells(part(&parts, "xl/worksheets/sheet1.xml"));
    assert_eq!(
        c,
        vec![
            (s("A1"), s("ID"), Some(s("1"))),
            (s("B1"), s("Name"), Some(s("1"))),
            (s("A2"), s("x"), None),
            (s("B2"), s("y"), None),
        ]
    );
    let styles = std::str::from_utf8(part(&parts, "xl/styles.xml")).expect("utf8");
    assert!(styles.contains("<b/>"));
}

/// Decodes ECMA-376 `ST_Xstring` escapes (`_xHHHH_`) the way a spreadsheet
/// reader does.
fn decode_xstring(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '_'
            && i + 6 < chars.len()
            && chars[i + 1] == 'x'
            && chars[i + 6] == '_'
            && chars[i + 2..i + 6].iter().all(char::is_ascii_hexdigit)
        {
            let hex: String = chars[i + 2..i + 6].iter().collect();
            let code = u32::from_str_radix(&hex, 16).expect("hex");
            out.push(char::from_u32(code).expect("BMP scalar"));
            i += 7;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[test]
fn special_characters_round_trip_including_control_characters() {
    let nasty = "a<b>&\"c\"'d' \u{0001}\u{0008}e\u{000B}\u{FFFE}\u{FFFF}f\r\n\t \u{65E5}\u{672C}\u{8A9E} \u{1F600}  g\u{0000}";
    let bytes = build_workbook(&[s("h<&>")], &[vec![nasty.to_string()]]).expect("build");
    let parts = read_parts(&bytes);
    let sheet = part(&parts, "xl/worksheets/sheet1.xml");
    assert_well_formed(sheet);
    let raw = std::str::from_utf8(sheet).expect("utf8");
    assert!(
        raw.contains("_x0001__x0008_e_x000B__xFFFE__xFFFF_f"),
        "{raw}"
    );
    let c = cells(sheet);
    assert_eq!(decode_xstring(&c[0].1), "h<&>");
    assert_eq!(decode_xstring(&c[1].1), nasty);
}

#[test]
fn statute_id_with_u0001_round_trips() {
    let id = "ctrl\u{0001}char-statute";
    let bytes = build_workbook(&[s("Statute")], &[vec![id.to_string()]]).expect("build");
    let parts = read_parts(&bytes);
    let c = cells(part(&parts, "xl/worksheets/sheet1.xml"));
    assert_eq!(decode_xstring(&c[1].1), id);
}

#[test]
fn literal_escape_sequences_in_data_are_protected() {
    let text = "_x0041_ and _x00e9_ stay literal, _x12_ and _xZZZZ_ need nothing";
    let bytes = build_workbook(&[s("h")], &[vec![text.to_string()]]).expect("build");
    let parts = read_parts(&bytes);
    let sheet = part(&parts, "xl/worksheets/sheet1.xml");
    let raw = std::str::from_utf8(sheet).expect("utf8");
    assert!(raw.contains("_x005F_x0041_"), "{raw}");
    let c = cells(sheet);
    assert_eq!(decode_xstring(&c[1].1), text);
}

#[test]
fn cell_limit_counts_characters_not_escape_sequences() {
    // Excel's 32,767 limit applies to the cell text; escapes do not count.
    let controls = "\u{0001}".repeat(MAX_CELL_CHARS);
    assert!(build_workbook(&[s("h")], &[vec![controls]]).is_ok());
    let over = "\u{0001}".repeat(MAX_CELL_CHARS + 1);
    assert!(build_workbook(&[s("h")], &[vec![over]]).is_err());
}

#[test]
fn more_than_26_columns_use_multi_letter_references() {
    let header: Vec<String> = (0..80).map(|i| format!("h{i}")).collect();
    let row: Vec<String> = (0..80).map(|i| format!("v{i}")).collect();
    let bytes = build_workbook(&header, &[row]).expect("build");
    let parts = read_parts(&bytes);
    let c = cells(part(&parts, "xl/worksheets/sheet1.xml"));
    let refs: Vec<&str> = c.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(refs[0], "A1");
    assert_eq!(refs[25], "Z1");
    assert_eq!(refs[26], "AA1");
    assert_eq!(refs[27], "AB1");
    assert_eq!(refs[51], "AZ1");
    assert_eq!(refs[52], "BA1");
    assert_eq!(refs[79], "CB1");
    assert_eq!(refs[80], "A2");
    assert_eq!(refs[159], "CB2");
}

#[test]
fn column_names_boundaries() {
    assert_eq!(column_name(0), "A");
    assert_eq!(column_name(25), "Z");
    assert_eq!(column_name(26), "AA");
    assert_eq!(column_name(701), "ZZ");
    assert_eq!(column_name(702), "AAA");
    assert_eq!(column_name(16_383), "XFD");
}

#[test]
fn oversized_cell_and_too_many_columns_are_errors() {
    let big = "x".repeat(MAX_CELL_CHARS + 1);
    assert!(build_workbook(&[s("h")], &[vec![big]]).is_err());
    let ok = "x".repeat(MAX_CELL_CHARS);
    assert!(build_workbook(&[s("h")], &[vec![ok]]).is_ok());
    let wide: Vec<String> = (0..=MAX_COLS).map(|i| i.to_string()).collect();
    assert!(build_workbook(&wide, &[]).is_err());
}

#[test]
fn ragged_rows_are_accepted() {
    let bytes = build_workbook(&[s("a"), s("b")], &[vec![s("only")]]).expect("build");
    let parts = read_parts(&bytes);
    let c = cells(part(&parts, "xl/worksheets/sheet1.xml"));
    assert_eq!(c.len(), 3);
}

#[test]
fn literal_escape_prefix_before_an_encoded_character_round_trips() {
    // `_x00AB` followed by a character that is itself written as `_xHHHH_`
    // would otherwise produce `_x00AB_x0001_`, which readers decode as `«`.
    for text in ["_x00AB\u{0001}", "_x00ab\u{FFFF}", "a_x1234\u{001F}z"] {
        let bytes = build_workbook(&[s("h")], &[vec![text.to_string()]]).expect("build");
        let parts = read_parts(&bytes);
        let c = cells(part(&parts, "xl/worksheets/sheet1.xml"));
        assert_eq!(decode_xstring(&c[1].1), text);
    }
}
