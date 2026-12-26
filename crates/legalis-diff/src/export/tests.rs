use super::*;
use crate::service_error::ServiceError;
use crate::{ChangeTarget, diff};
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};

fn clock() -> FixedClock {
    // 2024-05-01T12:00:00Z
    FixedClock::from_unix_seconds(1_714_564_800).unwrap()
}

fn test_diff() -> StatuteDiff {
    let old = Statute::new(
        "test-law",
        "Old Title",
        Effect::new(EffectType::Grant, "Benefit"),
    );
    let mut new = old.clone();
    new.title = "New Title".into();
    diff(&old, &new).unwrap()
}

/// One change of every kind, with values that are markup somewhere.
fn every_change() -> StatuteDiff {
    let change = |change_type, key: &str, old: Option<&str>, new: Option<&str>| Change {
        change_type,
        target: ChangeTarget::Metadata { key: key.into() },
        description: format!("about {key}"),
        old_value: old.map(str::to_string),
        new_value: new.map(str::to_string),
    };
    let mut diff = test_diff();
    diff.statute_id = "a<b>&_c".into();
    diff.changes = vec![
        change(
            ChangeType::Added,
            "k1",
            None,
            Some("  </w:t> & added\n\tline 2"),
        ),
        change(ChangeType::Removed, "k2", Some("gone \u{1} 'x'"), None),
        change(ChangeType::Modified, "k3", Some("before"), Some("after")),
        change(ChangeType::Reordered, "k4", Some("1"), Some("2")),
        change(ChangeType::Added, "k5", None, None),
    ];
    diff
}

#[test]
fn a_listing_has_a_sign_before_every_line() {
    let listing = generate_unified_diff(&every_change());
    let lines: Vec<&str> = listing.lines().collect();
    let label = |key: &str| format!("{}: ", ChangeTarget::Metadata { key: key.into() });
    assert_eq!(&lines[..2], ["--- a/a<b>&_c", "+++ b/a<b>&_c"]);
    assert_eq!(lines[3], format!("+{}  </w:t> & added", label("k1")));
    assert_eq!(lines[4], "+\tline 2");
    assert_eq!(lines[6], format!("-{}before", label("k3")));
    assert_eq!(lines[7], format!("+{}after", label("k3")));
    assert_eq!(lines[8], format!(" {}reordered", label("k4")));
    assert_eq!(lines[9], format!(" {}about k5", label("k5")));
}

#[test]
fn test_latex_redline() {
    let latex = generate_latex_redline(&test_diff());
    assert!(latex.contains("\\documentclass"));
    assert!(latex.contains("\\textcolor"));
    assert!(latex.contains("test-law"));
    let latex = generate_latex_redline(&every_change());
    assert!(latex.contains("a<b>\\&\\_c"));
    assert_eq!(
        latex_escape("a\\b & $1 #x {y}~^\n\n%_"),
        "a\\textbackslash{}b \\& \\$1 \\#x \\{y\\}\\textasciitilde{}\\textasciicircum{}  \\%\\_"
    );
}

#[test]
fn a_changelog_has_every_change() {
    let changelog = generate_changelog_at(&every_change(), "1.1.0", &clock());
    assert!(changelog.starts_with("# Changelog\n\n## [1.1.0] - 2024-05-01\n"));
    assert!(changelog.contains("### Statute: a\\<b\\>\\&\\_c\n"));
    for (section, key) in [
        ("Added", "k1"),
        ("Changed", "k3"),
        ("Reordered", "k4"),
        ("Removed", "k2"),
    ] {
        let (_, rest) = changelog
            .split_once(&format!("#### {section}\n\n"))
            .unwrap();
        assert!(
            rest.split("\n\n").next().unwrap().contains(key),
            "{section}"
        );
    }
}

#[test]
fn html_has_colours_if_they_are_wanted() {
    let mut config = PdfConfig::default();
    let html = generate_html(&every_change(), &config);
    assert!(html.contains("rgb(144, 238, 144)"));
    assert!(html.contains("&lt;/w:t&gt; &amp; added"));
    assert!(html.contains("a&lt;b&gt;&amp;_c"));
    config.syntax_highlighting = false;
    let html = generate_html(&every_change(), &config);
    assert!(!html.contains("rgb(") && html.contains("line-through"));
}

/// What a reader of the format makes of the document when it accepts or
/// rejects all changes: the paragraphs that are left.
#[cfg(feature = "docx")]
fn resolved(document: &str, accept: bool) -> Vec<String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(document);
    let (gone, mut paragraphs) = (if accept { "w:del" } else { "w:ins" }, Vec::new());
    let (mut text, mut hidden, mut open) = (String::new(), 0, false);
    let mut joins_next = false;
    loop {
        let event = reader.read_event().unwrap();
        let name = |name: &[u8]| String::from_utf8(name.to_vec()).unwrap();
        match event {
            Event::Start(e) => match name(e.name().as_ref()).as_str() {
                "w:t" | "w:delText" => open = true,
                tag if tag == gone => hidden += 1,
                _ => {}
            },
            Event::Empty(e) => match name(e.name().as_ref()).as_str() {
                "w:br" if hidden == 0 => text.push('\n'),
                "w:tab" if hidden == 0 => text.push('\t'),
                // The mark of the paragraph.
                tag if tag == gone => joins_next = true,
                _ => {}
            },
            Event::Text(e) if open && hidden == 0 => text.push_str(&e.decode().unwrap()),
            Event::GeneralRef(e) if open && hidden == 0 => {
                text.push_str(match e.decode().unwrap().as_ref() {
                    "amp" => "&",
                    "lt" => "<",
                    "gt" => ">",
                    "quot" => "\"",
                    "#39" => "'",
                    other => panic!("{other}"),
                });
            }
            Event::End(e) => match name(e.name().as_ref()).as_str() {
                "w:t" | "w:delText" => open = false,
                "w:p" if std::mem::take(&mut joins_next) => {}
                "w:p" => paragraphs.push(std::mem::take(&mut text)),
                tag if tag == gone => hidden -= 1,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    assert!(text.is_empty());
    paragraphs
}

#[cfg(feature = "docx")]
#[test]
fn accepting_gives_the_new_values_and_rejecting_the_old_ones() {
    let bytes = generate_docx(&every_change(), "A \"B\" <c>", &clock()).unwrap();
    assert_eq!(
        bytes,
        generate_docx(&every_change(), "A \"B\" <c>", &clock()).unwrap()
    );
    let mut archive = oxiarc_archive::zip::ZipReader::new(std::io::Cursor::new(bytes)).unwrap();
    let mut part = |name: &str| {
        let entry = archive.entry_by_name(name).unwrap().clone();
        String::from_utf8(archive.extract(&entry).unwrap()).unwrap()
    };
    assert!(part("[Content_Types].xml").contains("PartName=\"/word/document.xml\""));
    assert!(part("_rels/.rels").contains("Target=\"word/document.xml\""));
    let document = part("word/document.xml");
    assert!(
        document.contains("w:author=\"A &quot;B&quot; &lt;c&gt;\" w:date=\"2024-05-01T12:00:00Z\"")
    );
    let label =
        |key: &str, rest: &str| format!("{}: {rest}", ChangeTarget::Metadata { key: key.into() });
    let heading = "Changes to Statute: a<b>&_c".to_string();
    assert_eq!(
        resolved(&document, true),
        [
            heading.clone(),
            label("k1", "  </w:t> & added\n\tline 2"),
            label("k3", "after"),
            label("k4", "about k4"),
            label("k5", "about k5"),
        ]
    );
    assert_eq!(
        resolved(&document, false),
        [
            heading,
            label("k2", "gone \u{FFFD} 'x'"),
            label("k3", "before"),
            label("k4", "about k4"),
            label("k5", "about k5"),
        ]
    );
}

#[cfg(not(feature = "docx"))]
#[test]
fn a_word_document_needs_the_feature() {
    let result = generate_docx(&test_diff(), "A", &clock());
    assert!(matches!(result, Err(ServiceError::Unsupported { .. })));
}

#[cfg(not(feature = "pdf"))]
#[test]
fn a_pdf_needs_the_feature() {
    let result = generate_pdf(&test_diff(), &PdfConfig::default(), None);
    assert!(matches!(result, Err(ServiceError::Unsupported { .. })));
}

#[cfg(feature = "pdf")]
mod pages {
    use super::*;

    /// The strings that the page contents show, one for each operator.
    fn shown(pdf: &[u8]) -> Vec<String> {
        String::from_utf8_lossy(pdf)
            .lines()
            .filter_map(|line| Some(line.strip_prefix('(')?.strip_suffix(") Tj")?.to_string()))
            .collect()
    }

    fn count(pdf: &[u8], needle: &str) -> usize {
        String::from_utf8_lossy(pdf).matches(needle).count()
    }

    #[test]
    fn a_pdf_shows_every_change() {
        let mut diff = every_change();
        diff.changes[1].old_value = Some("§ 1 (a) \\ 'x' `y`".into());
        let pdf = generate_pdf(&diff, &PdfConfig::default(), None).unwrap();
        assert!(pdf.starts_with(b"%PDF-1."));
        assert!(pdf.trim_ascii_end().ends_with(b"%%EOF"));
        let text = shown(&pdf);
        assert_eq!(text[0], "Changes to Statute: a<b>&_c");
        for line in [
            "  </w:t> & added",
            "    line 2",
            "\\247 1 \\(a\\) \\\\ \\251x\\251 \\301y\\301",
            "before",
            "after",
            "about k5",
        ] {
            assert!(text.iter().any(|shown| shown == line), "{line}: {text:?}");
        }
        // Three deletions: k2, k3 and the old order of k4.
        assert_eq!(count(&pdf, " l S"), 3);
        assert_eq!(
            pdf,
            generate_pdf(&diff, &PdfConfig::default(), None).unwrap()
        );

        let config = PdfConfig {
            syntax_highlighting: false,
            ..Default::default()
        };
        let plain = generate_pdf(&diff, &config, None).unwrap();
        assert_eq!(shown(&plain), text);
        assert_eq!(count(&plain, " l S"), 3);
        assert!(plain.len() < pdf.len());
    }

    #[test]
    fn long_texts_are_wrapped_and_continued_on_the_next_page() {
        let mut diff = test_diff();
        let words: Vec<String> = (0..4_000).map(|i| format!("word{i}")).collect();
        diff.changes[0].new_value = Some(words.join(" "));
        diff.changes[0].old_value = Some("x".repeat(1_000));
        let pdf = generate_pdf(&diff, &PdfConfig::default(), None).unwrap();
        assert!(
            count(&pdf, "/Type /Page\n") >= 5,
            "{}",
            count(&pdf, "/Type /Page\n")
        );
        let text = shown(&pdf);
        let rows: Vec<&String> = text.iter().filter(|row| row.starts_with("word")).collect();
        let joined: String = rows.iter().map(|row| row.as_str()).collect();
        assert_eq!(joined, words.join(" "));
        assert!(rows.iter().all(|row| row.len() < 110));
        let xs: String = text
            .iter()
            .filter(|row| row.starts_with("xx"))
            .cloned()
            .collect();
        assert_eq!(xs.len(), 1_000);
    }

    /// A TrueType font with an empty, 500 units wide glyph for each character.
    fn font(characters: &str) -> Vec<u8> {
        fn words(values: &[u16]) -> Vec<u8> {
            values.iter().flat_map(|v| v.to_be_bytes()).collect()
        }
        let codes: std::collections::BTreeSet<u16> = characters.chars().map(|c| c as u16).collect();
        let glyphs = codes.len() as u16 + 1;
        let mut head = vec![0_u8; 54];
        head[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5_u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
        let mut hhea = vec![0_u8; 36];
        hhea[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
        hhea[34..].copy_from_slice(&glyphs.to_be_bytes());
        // Format 4: a segment for each code, and the closing one.
        let mut ends: Vec<u16> = codes.iter().copied().collect();
        ends.push(0xFFFF);
        let segments = ends.len() as u16;
        let mut deltas: Vec<u16> = (1..glyphs)
            .zip(&codes)
            .map(|(g, c)| g.wrapping_sub(*c))
            .collect();
        deltas.push(1);
        let mut cmap = words(&[0, 1, 3, 1, 0, 12]);
        cmap.extend(words(&[4, 16 + 8 * segments, 0, segments * 2, 0, 0, 0]));
        for part in [&ends[..], &[0], &ends, &deltas, &vec![0; ends.len()]] {
            cmap.extend(words(part));
        }
        let tables: [(&[u8; 4], Vec<u8>); 7] = [
            (b"cmap", cmap),
            (b"glyf", vec![0; 4]),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", words(&[500, 0].repeat(usize::from(glyphs)))),
            (b"loca", vec![0; (usize::from(glyphs) + 1) * 2]),
            (b"maxp", words(&[0, 0x5000, glyphs])),
        ];
        let mut file = words(&[1, 0, 7, 64, 2, 48]);
        let mut offset = 12 + 16 * tables.len();
        for (tag, data) in &tables {
            file.extend_from_slice(*tag);
            file.extend_from_slice(&[0; 4]);
            file.extend_from_slice(&(offset as u32).to_be_bytes());
            file.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += data.len().next_multiple_of(4);
        }
        for (_, data) in &tables {
            file.extend_from_slice(data);
            file.resize(file.len().next_multiple_of(4), 0);
        }
        file
    }

    #[test]
    fn other_scripts_need_a_font_that_has_them() {
        let mut diff = test_diff();
        diff.changes[0].new_value = Some("民法".into());
        let config = PdfConfig::default();
        let result = generate_pdf(&diff, &config, None);
        assert!(matches!(result, Err(ServiceError::NotConfigured { .. })));
        let ascii: String = (' '..='~').collect();
        let result = generate_pdf(&diff, &config, Some(&font(&ascii)));
        assert!(matches!(result, Err(ServiceError::InvalidInput(_))));
        let result = generate_pdf(&diff, &config, Some(b"no font"));
        assert!(matches!(result, Err(ServiceError::InvalidInput(_))));

        let pdf = generate_pdf(&diff, &config, Some(&font(&format!("{ascii}民法")))).unwrap();
        let text: String = String::from_utf8_lossy(&pdf)
            .lines()
            .filter_map(|line| line.strip_prefix('<')?.strip_suffix("> Tj"))
            .filter_map(|hex| char::from_u32(u32::from_str_radix(hex, 16).ok()?))
            .collect();
        assert!(text.contains("New:民法"), "{text}");
    }
}
