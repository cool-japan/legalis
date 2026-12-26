use super::object::Lexer;
use super::*;
use crate::InteropResult;
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn parse(text: &[u8]) -> InteropResult<Object> {
    Lexer::new(text, 0).object()
}

#[test]
fn objects_in_every_notation() -> TestResult {
    let string = |s: &str| Object::String(s.as_bytes().to_vec());
    for (text, object) in [
        (&b"  % a comment\r null"[..], Object::Null),
        (b"true", Object::Boolean(true)),
        (b"+17", Object::Integer(17)),
        (b"-.002", Object::Real(-0.002)),
        (b"4.", Object::Real(4.0)),
        (
            b"(a(b)\\)\\n\\053\\53x\\\r\ny\r\nz\\q)",
            string("a(b))\n++xy\nzq"),
        ),
        (b"<48 65 6C6>", string("Hel`")),
        (b"/A#42#4", Object::name("AB#4")),
        (b"/", Object::name("")),
        (b"12 0 R", Object::Reference((12, 0))),
        (
            b"[1 0 1 0 R/N(s)]",
            Object::Array(vec![
                Object::Integer(1),
                Object::Integer(0),
                Object::Reference((1, 0)),
                Object::name("N"),
                string("s"),
            ]),
        ),
        (
            b"<</K<</L null>>/M<00>>>",
            Object::Dictionary(Dictionary::of([
                (
                    "K",
                    Object::Dictionary(Dictionary::of([("L", Object::Null)])),
                ),
                ("M", string("\0")),
            ])),
        ),
    ] {
        assert_eq!(parse(text)?, object, "{}", String::from_utf8_lossy(text));
    }
    for text in [
        &b""[..],
        b"(a",
        b"<4",
        b"<4x>",
        b"[1",
        b"<</A 1>",
        b"<<1 2>>",
        b"nil",
        b"1.2.3",
        b"]",
        b"\\",
    ] {
        assert!(parse(text).is_err(), "{}", String::from_utf8_lossy(text));
    }
    assert!(parse(&b"[".repeat(1_000_000)).is_err());
    Ok(())
}

#[test]
fn texts_and_dates() {
    assert_eq!(
        text::decode(b"a\x92\xa0\x1a\xe9\r\n"),
        "a\u{2122}\u{20ac}\u{2c6}\u{e9}\n"
    );
    assert_eq!(text::decode(b"\xff\xfe\x42\x30"), "\u{3042}");
    assert_eq!(text::decode(b"\xef\xbb\xbf\xe3\x81\x82"), "\u{3042}");
    let language = b"\xfe\xff\x00\x1b\x00e\x00n\x00\x1b\x00a";
    assert_eq!(text::decode(language), "a");
    for (pdf, iso) in [
        ("D:20240131120000+09'00'", "2024-01-31T12:00:00+09:00"),
        ("D:20240131120000-0530", "2024-01-31T12:00:00-05:30"),
        ("D:20240131120000Z00'00'", "2024-01-31T12:00:00Z"),
        ("D:202401311200", "2024-01-31T12:00:00"),
        ("20240131", "2024-01-31"),
        ("D:202401", "2024-01"),
        ("D:2024", "2024"),
    ] {
        assert_eq!(text::date_to_iso(pdf).as_deref(), Some(iso));
    }
    for no_date in [
        "",
        "D:",
        "yesterday",
        "D:20241331",
        "D:20240131250000Z",
        "D:20240131120000+9",
    ] {
        assert_eq!(text::date_to_iso(no_date), None, "{no_date}");
    }
    for (iso, pdf) in [
        ("2024-01-31T12:00:00.5+09:00", "D:20240131120000+09'00'"),
        ("2024-01-31T12:00:00Z", "D:20240131120000Z"),
        ("2024-01-31T12:00:00", "D:20240131120000"),
        ("2024-01-31", "D:20240131"),
        ("2024-01", "D:202401"),
        ("2024", "D:2024"),
    ] {
        assert_eq!(text::date_from_iso(iso).as_deref(), Some(pdf));
    }
    assert_eq!(text::date_from_iso("soon"), None);
}

/// A file from its objects, with a table that is right.
fn file(objects: &[&str], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (n, object) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", n + 1).as_bytes());
    }
    let at = out.len();
    out.extend_from_slice(format!("{table}trailer\n{trailer}\nstartxref\n{at}\n%%EOF").as_bytes());
    out
}

#[test]
fn what_is_refused() -> TestResult {
    let error = |data: &[u8]| match Pdf::open(data) {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(error(b"").contains("not a PDF file"));
    assert!(error(b"%PDF-1.4\nnothing").contains("no pages"));
    let catalog = "<</Type/Catalog/Pages 2 0 R>>";
    let encrypted = file(&[catalog, "<</Kids[]>>"], "<</Root 1 0 R/Encrypt<</V 5>>>>");
    let result = Pdf::open(&encrypted);
    assert!(matches!(
        result,
        Err(crate::InteropError::UnsupportedFeature(_))
    ));
    // Pages that contain themselves.
    let endless = file(&[catalog, "<</Kids[2 0 R]>>"], "<</Root 1 0 R>>");
    assert!(Pdf::open(&endless)?.pages().is_err());
    // An object that is a reference to itself.
    let own = file(&[catalog, "<</Kids[]>>", "3 0 R"], "<</Root 1 0 R>>");
    let own = Pdf::open(&own)?;
    assert_eq!(own.resolve(&Object::Reference((3, 0))), Object::Null);
    Ok(())
}

#[test]
fn a_file_after_other_bytes_and_with_inheritance() -> TestResult {
    let mut data = b"HTTP/1.1 200\r\n\r\n".to_vec();
    data.extend(file(
        &[
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Kids[3 0 R 4 0 R]/MediaBox[0 0 9 9]>>",
            "<</Kids[5 0 R]/MediaBox 6 0 R>>",
            "<</Type/Page>>",
            "<</Type/Page/Rotate 90>>",
            "[0 0 1 1]",
        ],
        "<</Root 1 0 R>>",
    ));
    let pdf = Pdf::open(&data)?;
    assert!(!pdf.newest_is_damaged());
    let pages = pdf.pages()?;
    let boxes: Vec<_> = pages
        .iter()
        .map(|(page, d)| (page.0, pdf.array(d.get("MediaBox")).len()))
        .collect();
    assert_eq!(boxes, [(5, 4), (4, 4)]);
    assert_eq!(pdf.array(pages[0].1.get("MediaBox"))[2], Object::Integer(1));
    Ok(())
}

/// Many references to one long object, and a small stream that is long when
/// it is expanded.
#[test]
fn work_is_bounded() -> TestResult {
    let long = format!("({})", "a".repeat(1 << 20));
    let objects = ["<</Type/Catalog/Pages 2 0 R>>", "<</Kids[]>>", &long];
    let data = file(&objects, "<</Root 1 0 R>>");
    let pdf = Pdf::open(&data)?;
    for _ in 0..40 {
        pdf.resolve(&Object::Reference((3, 0)));
    }
    assert!(pdf.check_complete().is_err());

    let bomb = oxiarc_deflate::zlib_compress(&vec![0; 60 << 20], 6)?;
    let mut writer = write::Writer::new();
    let pages = writer.add(Dictionary::of([("Kids", Object::Array(Vec::new()))]));
    let root = writer.add(Dictionary::of([("Pages", Object::Reference(pages))]));
    let bomb = writer.add_stream(Dictionary::default(), bomb);
    let data = writer.file(root, None);
    // The stream that the writer compressed once more.
    let twice = String::from_utf8_lossy(&data).contains("/Filter /FlateDecode");
    assert!(twice);
    let place = data
        .windows(12)
        .position(|w| w == b"/FlateDecode")
        .ok_or("no filter")?;
    let mut data = data;
    data.splice(place..place + 12, *b"[/Fl/Fl]    ");
    let pdf = Pdf::open(&data)?;
    let stream = |n: usize| {
        let mut found = None;
        for _ in 0..n {
            found = pdf.stream(Some(&Object::Reference(bomb)));
        }
        found.map(|s| s.len())
    };
    assert_eq!(stream(1), Some(60 << 20));
    assert_eq!(stream(5), None);
    Ok(())
}

fn object() -> impl Strategy<Value = Object> {
    let leaf = prop_oneof![
        Just(Object::Null),
        any::<bool>().prop_map(Object::Boolean),
        any::<i64>().prop_map(Object::Integer),
        (-1_000_000i32..1_000_000).prop_map(|n| Object::Real(f64::from(n) / 16.0 + 0.03125)),
        prop::collection::vec(any::<u8>(), 0..20).prop_map(Object::String),
        prop::collection::vec(1..=255u8, 0..10).prop_map(Object::Name),
        (any::<u32>(), any::<u16>()).prop_map(Object::Reference),
    ];
    leaf.prop_recursive(4, 40, 5, |inner| {
        let key = prop::collection::vec(1..=255u8, 1..5);
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Object::Array),
            prop::collection::btree_map(key, inner, 0..5)
                .prop_map(|map| Object::Dictionary(Dictionary(map))),
        ]
    })
}

proptest! {
    #[test]
    fn what_is_written_is_read(object in object()) {
        let mut out = Vec::new();
        object.write(&mut out);
        prop_assert_eq!(parse(&out)?, object);
    }

    #[test]
    fn any_text_is_a_text_string(s in "\\PC*") {
        prop_assert_eq!(text::decode(&text::encode(&s)), s);
    }

    #[test]
    fn no_bytes_are_a_panic(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        let _ = parse(&bytes);
        let text = text::decode(&bytes);
        let _ = text::date_to_iso(&text);
        let mut data = b"%PDF-1.7\n".to_vec();
        data.extend(&bytes);
        let _ = Pdf::open(&data);
    }
}
