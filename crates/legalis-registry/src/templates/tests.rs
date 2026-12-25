use super::*;
use chrono::TimeZone;
use legalis_core::{Effect, EffectType, Statute};

fn entry(id: &str, title: &str, tag: &str, version: u32) -> StatuteEntry {
    let statute = Statute::new(id, title, Effect::new(EffectType::Grant, "relief"));
    let mut entry = StatuteEntry::new(statute, "JP");
    entry.tags = vec![tag.to_string()];
    entry.version = version;
    entry.metadata.insert("b".into(), "2".into());
    entry.metadata.insert("a".into(), "1".into());
    entry.effective_date = Utc.with_ymd_and_hms(2025, 4, 1, 0, 0, 0).single();
    entry
}

fn registry(entries: Vec<StatuteEntry>) -> StatuteRegistry {
    let mut registry = StatuteRegistry::new();
    for entry in entries {
        registry.register(entry).expect("register");
    }
    registry
}

fn manager(template: ReportTemplate) -> TemplateManager {
    let mut manager = TemplateManager::new();
    manager.add_template(template);
    manager
}

fn template(format: ExportFormat, fields: &[&str]) -> ReportTemplate {
    let mut template = ReportTemplate::new("r", TemplateType::Summary, format);
    template.fields = fields.iter().map(|f| f.to_string()).collect();
    template
}

#[test]
fn filters_sorting_and_every_field() {
    let registry = registry(vec![
        entry("b", "Second", "tax", 3),
        entry("a", "First", "tax", 2),
        entry("c", "Third", "civil", 1),
    ]);
    let csv = manager(
        template(
            ExportFormat::Csv,
            &["id", "tags", "metadata", "effective_date", "expiry_date"],
        )
        .with_filter("tags", "TAX")
        .with_sort_by("version"),
    )
    .export(&registry, "r")
    .expect("csv");
    assert_eq!(
        csv,
        "id,tags,metadata,effective_date,expiry_date\n\
         a,tax,a=1; b=2,2025-04-01T00:00:00+00:00,\n\
         b,tax,a=1; b=2,2025-04-01T00:00:00+00:00,\n"
    );
    let by_id = manager(template(ExportFormat::Csv, &["id", "metadata.b"]))
        .export(&registry, "r")
        .expect("csv");
    assert_eq!(by_id, "id,metadata.b\na,2\nb,2\nc,2\n");
}

#[test]
fn unknown_names_are_errors() {
    let empty = StatuteRegistry::new();
    for bad in [
        template(ExportFormat::Csv, &["titel"]),
        template(ExportFormat::Json, &["id"]).with_filter("stat", "x"),
        template(ExportFormat::Html, &["id"]).with_sort_by("nope"),
    ] {
        assert!(manager(bad).export(&empty, "r").is_err());
    }
}

#[test]
fn markdown_keeps_one_row_per_statute() {
    let registry = registry(vec![entry("a", "x | y\nz <b>", "t", 1)]);
    let md = manager(template(ExportFormat::Markdown, &["title"]))
        .export(&registry, "r")
        .expect("markdown");
    assert_eq!(md, "# r\n\n| title |\n| --- |\n| x \\| y z &lt;b> |\n");
}

#[test]
fn pdf_is_not_text() {
    let manager = manager(template(ExportFormat::Pdf, &["id"]));
    let registry = StatuteRegistry::new();
    let err = manager.export(&registry, "r").expect_err("binary");
    assert!(err.to_string().contains("export_bytes"), "{err}");
}

#[cfg(not(feature = "pdf"))]
#[test]
fn pdf_without_the_feature_is_unsupported() {
    let manager = manager(template(ExportFormat::Pdf, &["id"]));
    let err = manager
        .export_bytes(&StatuteRegistry::new(), "r")
        .expect_err("feature off");
    assert!(err.is_unsupported(), "{err}");
}

#[cfg(feature = "pdf")]
mod pdf_output {
    use super::*;

    /// The strings shown by the `(...) Tj` operators of the content streams.
    fn literals(pdf: &[u8]) -> Vec<String> {
        String::from_utf8_lossy(pdf)
            .lines()
            .filter_map(|line| line.strip_prefix('(')?.strip_suffix(") Tj"))
            .map(|s| {
                s.replace("\\(", "(")
                    .replace("\\)", ")")
                    .replace("\\\\", "\\")
            })
            .collect()
    }

    #[test]
    fn ascii_report_shows_every_row_and_paginates() {
        let entries = (0..30)
            .map(|i| entry(&format!("S-{i:02}"), "Relief (part)", "t", 1))
            .collect();
        let pdf = manager(template(ExportFormat::Pdf, &["id", "title"]))
            .export_bytes(&registry(entries), "r")
            .expect("pdf");
        assert!(pdf.starts_with(b"%PDF-"));
        let shown = literals(&pdf);
        assert_eq!(shown[0], "r");
        assert!(shown.contains(&"id: S-29".to_string()), "{shown:?}");
        assert!(shown.contains(&"title: Relief (part)".to_string()));
        assert!(String::from_utf8_lossy(&pdf).contains("/Count 2"));
    }

    #[test]
    fn other_scripts_need_a_font() {
        let registry = registry(vec![entry("a", "所得税法", "t", 1)]);
        let err = manager(template(ExportFormat::Pdf, &["title"]))
            .export_bytes(&registry, "r")
            .expect_err("no font");
        assert!(err.is_not_configured(), "{err}");
    }

    /// A TrueType font with one empty glyph per character of `chars`
    /// (`head`, `hhea`, `maxp`, `hmtx`, `cmap` format 4, `loca`, `glyf`).
    fn font(chars: &[char]) -> Vec<u8> {
        let be16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_be_bytes());
        let mut sorted: Vec<u16> = chars.iter().map(|&c| c as u16).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let glyphs = sorted.len() as u16 + 1;

        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[34..36].copy_from_slice(&glyphs.to_be_bytes());
        let mut maxp = vec![0u8; 6];
        maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&glyphs.to_be_bytes());
        let mut hmtx = Vec::new();
        for _ in 0..glyphs {
            be16(&mut hmtx, 500);
            be16(&mut hmtx, 0);
        }
        // One segment per character, then the closing 0xFFFF segment.
        let segments = sorted.len() as u16 + 1;
        let mut sub = Vec::new();
        for v in [4, 16 + 8 * segments, 0, segments * 2, 0, 0, 0] {
            be16(&mut sub, v);
        }
        for &c in &sorted {
            be16(&mut sub, c);
        }
        be16(&mut sub, 0xFFFF);
        be16(&mut sub, 0);
        for &c in &sorted {
            be16(&mut sub, c);
        }
        be16(&mut sub, 0xFFFF);
        for (i, &c) in sorted.iter().enumerate() {
            be16(&mut sub, (i as u16 + 1).wrapping_sub(c));
        }
        be16(&mut sub, 1);
        for _ in 0..segments {
            be16(&mut sub, 0);
        }
        let mut cmap = Vec::new();
        for v in [0, 1, 3, 1, 0, 12] {
            be16(&mut cmap, v);
        }
        cmap.extend(sub);
        let loca = vec![0u8; (glyphs as usize + 1) * 2];
        let glyf = vec![0u8; 4];

        let tables: [(&[u8; 4], Vec<u8>); 7] = [
            (b"cmap", cmap),
            (b"glyf", glyf),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", hmtx),
            (b"loca", loca),
            (b"maxp", maxp),
        ];
        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        for v in [tables.len() as u16, 64, 2, 48] {
            be16(&mut out, v);
        }
        let mut offset = 12 + 16 * tables.len();
        for (tag, data) in &tables {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += data.len().next_multiple_of(4);
        }
        for (_, data) in &tables {
            out.extend_from_slice(data);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        out
    }

    #[test]
    fn a_supplied_font_prints_japanese() {
        let registry = registry(vec![entry("a", "所得税法", "t", 1)]);
        let mut manager = manager(template(ExportFormat::Pdf, &["title"]));
        let needed: Vec<char> = "r title: 所得税法".chars().collect();
        manager.set_pdf_font(font(&needed));
        let pdf = manager.export_bytes(&registry, "r").expect("pdf");
        // Each glyph is shown by its own operator, as UTF-16BE hex.
        let shown: String = String::from_utf8_lossy(&pdf)
            .lines()
            .filter_map(|line| line.strip_prefix('<')?.strip_suffix("> Tj"))
            .filter_map(|hex| u32::from_str_radix(hex, 16).ok())
            .filter_map(char::from_u32)
            .collect();
        assert_eq!(shown, "rtitle: 所得税法");

        manager.set_pdf_font(font(&['r']));
        let err = manager.export_bytes(&registry, "r").expect_err("no glyph");
        assert!(err.to_string().contains("no glyph"), "{err}");
        manager.set_pdf_font(b"not a font".to_vec());
        assert!(manager.export_bytes(&registry, "r").is_err());
    }
}
