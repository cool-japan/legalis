use super::*;
use crate::error::ServiceError;
use legalis_core::formats::XmlConverter;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use legalis_net::http::{HttpClient, HttpClientOptions};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use proptest::prelude::*;

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "grant"))
}

fn entry(id: &str, title: &str) -> StatuteEntry {
    StatuteEntry::new(statute(id, title), "JP")
}

fn source(location: &str, format: GovernmentDataFormat) -> ImportSource {
    ImportSource::new("gov", location, format).with_metadata(JURISDICTION_METADATA_KEY, "JP")
}

fn reader() -> SourceReader {
    let http = HttpClient::new(&HttpClientOptions::new().no_proxy()).expect("client");
    SourceReader::with_http(&http).expect("reader")
}

/// Statutes compare by their JSON.
fn value(statute: &Statute) -> serde_json::Value {
    serde_json::to_value(statute).expect("json")
}

fn parse(format: GovernmentDataFormat, text: &str) -> ParsedSource {
    parse_source(&source("x", format), text.as_bytes()).expect("parses")
}

const CSV: &str = "\
ID,Title,effect_type,effect,effective_date,status,tags,Ministry,version\r\n\
A-1,\"Act on \"\"Tax\"\", 2024\",Obligation,File a return,2024-04-01,Active,tax; revenue,Finance,9\r\n\
A-2,Road Act,,,,,,,\r\n\
,No id,,,,,,,\r\n\
A-4,Bad date,,,April 1,,,,\r\n\
A-5,Short row\r\n";

#[test]
fn an_https_style_source_is_fetched_parsed_and_stored() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("GET", "/export.csv")
        .respond(MockResponse::ok().body(CSV.as_bytes().to_vec()));
    let src = source(&server.url("/export.csv"), GovernmentDataFormat::Csv)
        .with_credentials("secret-token");
    let mut registry = StatuteRegistry::new();
    let result = BulkImporter::new()
        .import_from(&mut registry, &src, &reader())
        .expect("import");
    assert_eq!((result.imported, result.failed), (2, 3), "{result:?}");
    assert!(result.errors[0].starts_with("record 3: has no id"));
    assert!(result.errors[1].contains("April 1"));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer secret-token")
    );
    assert!(!format!("{src:?}").contains("secret-token"));

    let a1 = registry.get_uncached("A-1").expect("A-1");
    assert_eq!(a1.statute.title, "Act on \"Tax\", 2024");
    assert_eq!(a1.statute.effect.effect_type, EffectType::Obligation);
    assert_eq!(a1.statute.effect.description, "File a return");
    assert_eq!(a1.status, StatuteStatus::Active);
    assert_eq!(a1.tags, ["tax", "revenue"]);
    assert_eq!(
        a1.metadata.get("Ministry").map(String::as_str),
        Some("Finance")
    );
    assert!(!a1.metadata.contains_key("version") && a1.version == 1);
    assert_eq!(
        a1.effective_date.map(|d| d.to_rfc3339()).as_deref(),
        Some("2024-04-01T00:00:00+00:00")
    );
    // No condition was given, and none is made up.
    assert_eq!(a1.statute.discretion_logic.as_deref(), Some(NOT_FORMALISED));
    assert_eq!(a1.jurisdiction, "JP");
}

#[test]
fn debug_output_hides_credentials_in_the_location() {
    let src = source(
        "https://user:hunter2@laws.example/x?api_key=abc123&page=2",
        GovernmentDataFormat::Json,
    );
    let text = format!("{src:?}");
    assert!(
        !text.contains("hunter2") && !text.contains("abc123"),
        "{text}"
    );
    assert!(text.contains("page=2"), "{text}");
}

#[test]
fn failed_fetches_change_nothing() {
    let server = MockHttpServer::start().expect("server");
    server.on("GET", "/gone").respond(MockResponse::new(404));
    server
        .on("GET", "/moved")
        .respond(MockResponse::new(302).header("location", "https://elsewhere.invalid/"));
    server
        .on("GET", "/big")
        .respond(MockResponse::ok().body(vec![b' '; 2000]));
    server
        .on("GET", "/html")
        .respond(MockResponse::ok().body(b"<html>login</html>".to_vec()));
    let mut registry = StatuteRegistry::new();
    let reader = reader().with_max_bytes(1000);
    for path in ["/gone", "/moved", "/big", "/html"] {
        let src = source(&server.url(path), GovernmentDataFormat::Json);
        let result = BulkImporter::new().import_from(&mut registry, &src, &reader);
        assert!(result.is_err(), "{path}: {result:?}");
    }
    assert_eq!(registry.count(), 0);
}

#[test]
fn insecure_and_unknown_locations_are_refused() {
    let read = |location: &str, credentials: bool, plaintext: bool| {
        let mut src = source(location, GovernmentDataFormat::Json);
        if credentials {
            src = src.with_credentials("t");
        }
        reader().allow_plaintext(plaintext).read(&src)
    };
    for (location, credentials, plaintext) in [
        ("http://laws.invalid/x", false, false),
        ("http://laws.invalid/x", true, true),
        ("http://127.0.0.1@laws.invalid/x", true, false),
        ("http://localhost.invalid/x", true, false),
        ("ftp://laws.invalid/x", false, false),
        ("file:///a%20b", false, false),
    ] {
        assert!(
            matches!(
                read(location, credentials, plaintext),
                Err(ServiceError::InvalidInput(_))
            ),
            "{location}"
        );
    }
}

#[test]
fn files_are_read_within_the_import_directory() {
    let dir = tempfile::tempdir().expect("dir");
    let inside = dir.path().join("in");
    std::fs::create_dir(&inside).expect("mkdir");
    std::fs::write(inside.join("a.json"), b"[]").expect("write");
    std::fs::write(dir.path().join("secret.json"), b"[]").expect("write");
    let read =
        |reader: &SourceReader, path: &str| reader.read(&source(path, GovernmentDataFormat::Json));
    let confined = reader().with_base_dir(&inside);
    assert_eq!(read(&confined, "a.json").expect("read"), b"[]");
    assert!(matches!(
        read(&confined, "../secret.json"),
        Err(ServiceError::Refused(_))
    ));
    let absolute = dir.path().join("secret.json").display().to_string();
    assert!(matches!(
        read(&confined, &absolute),
        Err(ServiceError::Refused(_))
    ));
    assert!(read(&reader(), &absolute).is_ok());
    assert!(read(&reader(), &format!("file://{absolute}")).is_ok());
    assert!(read(&reader().with_max_bytes(1), &absolute).is_err());
    assert!(read(&reader(), &inside.display().to_string()).is_err());
    assert!(matches!(
        read(&reader(), "/nonexistent/x.json"),
        Err(ServiceError::Persistence(_))
    ));
}

#[test]
fn json_records_of_both_kinds() {
    let mut full = entry("E-1", "Entry").with_tag("t");
    full.version = 7;
    let mut bare = statute("S-1", "Statute").with_precondition(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    });
    bare.jurisdiction = Some("US".into());
    let doc = serde_json::json!({"statutes": [full, bare, {"id": 5}]});
    let parsed = parse(GovernmentDataFormat::Json, &doc.to_string());
    assert_eq!(parsed.errors.len(), 1);
    assert!(parsed.errors[0].starts_with("record 3:"));
    assert_eq!(parsed.entries[0].tags, ["t"]);
    // The registry keeps its own books.
    assert_eq!(parsed.entries[0].version, 1);
    assert_ne!(parsed.entries[0].registry_id, full.registry_id);
    assert_eq!(parsed.entries[1].jurisdiction, "US");
    assert_eq!(value(&parsed.entries[1].statute), value(&bare));
    // One record without a wrapper.
    let one = serde_json::to_string(&bare).expect("json");
    assert_eq!(parse(GovernmentDataFormat::Json, &one).entries.len(), 1);
}

#[test]
fn deeply_nested_conditions_and_missing_jurisdictions_fail_the_record() {
    let mut deep = Condition::Age {
        operator: ComparisonOp::Equal,
        value: 1,
    };
    for _ in 0..legalis_core::MAX_CONDITION_DEPTH + 1 {
        deep = Condition::Not(Box::new(deep));
    }
    let mut bad = entry("D", "Deep");
    bad.statute.preconditions.push(deep);
    // Straight into the shared check: the JSON reader has a limit as well.
    let doc = serde_json::to_string(&bad);
    if let Ok(doc) = doc
        && let Ok(parsed) = parse_source(&source("x", GovernmentDataFormat::Json), doc.as_bytes())
    {
        assert!(parsed.entries.is_empty(), "{:?}", parsed.errors);
    }

    let nowhere = ImportSource::new("gov", "x", GovernmentDataFormat::Csv);
    let parsed = parse_source(&nowhere, b"id,title\nA,B\n").expect("parses");
    assert!(parsed.entries.is_empty() && parsed.errors[0].contains("jurisdiction"));
}

#[test]
fn delimited_tables_and_headers() {
    let dsv = |delimiter| GovernmentDataFormat::Dsv { delimiter };
    let parsed = parse(dsv('\t'), "\u{FEFF}statute_id\ttitle\nA\tB, C\n");
    assert_eq!(parsed.entries[0].statute.title, "B, C");
    for (format, text) in [
        (dsv('"'), "id,title\n"),
        (dsv('、'), "id、title\n"),
        (GovernmentDataFormat::Csv, "name,title\nA,B\n"),
        (GovernmentDataFormat::Csv, "id,title,Title\nA,B,C\n"),
    ] {
        assert!(parse_source(&source("x", format), text.as_bytes()).is_err());
    }
    let sjis = parse_source(&source("x", GovernmentDataFormat::Csv), &[0x96, 0x40]);
    assert!(matches!(sjis, Err(ServiceError::InvalidInput(_))));
}

#[test]
fn xml_documents_and_lists() {
    let a = statute("A", "One & only").with_precondition(Condition::Income {
        operator: ComparisonOp::LessThan,
        value: 50_000,
    });
    let b = statute("B", "Two");
    let one = XmlConverter::to_xml(&a).expect("xml");
    let parsed = parse(GovernmentDataFormat::Xml, &one);
    assert_eq!(value(&parsed.entries[0].statute), value(&a));

    let body = |xml: &str| xml[xml.find("<statute").expect("root")..].to_string();
    let list = format!(
        "<?xml version=\"1.0\"?>\n<statutes>\n{}\n<other/>{}</statutes>",
        body(&one),
        body(&XmlConverter::to_xml(&b).expect("xml"))
    );
    let parsed = parse(GovernmentDataFormat::Xml, &list);
    let ids: Vec<&str> = parsed
        .entries
        .iter()
        .map(|e| e.statute.id.as_str())
        .collect();
    assert_eq!(ids, ["A", "B"]);
    assert_eq!(value(&parsed.entries[0].statute), value(&a));
    assert_eq!(parsed.errors.len(), 1);
    for broken in ["<statutes><statute>", "<statutes>text</statutes>", "", "{}"] {
        let result = parse_source(&source("x", GovernmentDataFormat::Xml), broken.as_bytes());
        assert!(
            result.map_or(true, |p| p.entries.is_empty()),
            "{broken} gave statutes"
        );
    }
}

const AKN: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<akn:akomaNtoso xmlns:akn="http://docs.oasis-open.org/legaldocml/ns/akn/3.0">
 <akn:act name="ukpga">
  <akn:meta><akn:identification source="#gov">
   <akn:FRBRWork>
    <akn:FRBRthis value="/akn/uk/act/2010-04-08/15/!main"/>
    <akn:FRBRuri value="/akn/uk/act/2010-04-08/15"/>
    <akn:FRBRdate date="2010-04-08" name="enactment"/>
    <akn:FRBRcountry value="gb"/>
   </akn:FRBRWork>
   <akn:FRBRExpression><akn:FRBRuri value="/akn/uk/act/2010-04-08/15/eng"/></akn:FRBRExpression>
  </akn:identification></akn:meta>
  <akn:preface><akn:p><akn:shortTitle>Equality Act 2010</akn:shortTitle></akn:p></akn:preface>
  <akn:body>
   <akn:section eId="sec_4"><akn:num>4</akn:num><akn:heading>The protected characteristics</akn:heading>
    <akn:content><akn:p>The following are protected &amp; listed: <akn:i>age</akn:i>;</akn:p><akn:p>disability.</akn:p></akn:content>
   </akn:section>
  </akn:body>
 </akn:act>
</akn:akomaNtoso>"##;

#[test]
fn akoma_ntoso_acts() {
    let parsed = parse(GovernmentDataFormat::AkomaNtoso, AKN);
    let entry = &parsed.entries[0];
    assert_eq!(entry.statute.id, "uk-act-2010-04-08-15");
    assert_eq!(entry.statute.title, "Equality Act 2010");
    assert_eq!(entry.jurisdiction, "GB");
    assert_eq!(
        entry.statute.effect.description,
        "4 The protected characteristics\nThe following are protected & listed: age;\ndisability."
    );
    assert_eq!(
        entry.statute.discretion_logic.as_deref(),
        Some(NOT_FORMALISED)
    );
    assert_eq!(entry.metadata["akn_work_date"], "2010-04-08");
    assert_eq!(
        value(&parse(GovernmentDataFormat::LegalDocML, AKN).entries[0].statute),
        value(&entry.statute)
    );

    for (from, to) in [
        ("akn:act", "akn:judgment"),
        ("akomaNtoso", "html"),
        ("akn:FRBRWork", "akn:FRBRItem"),
        ("</akn:body>", ""),
        ("&amp;", "&undefined;"),
        ("<akn:akomaNtoso", "<!DOCTYPE x []><akn:akomaNtoso"),
    ] {
        let parsed = parse(GovernmentDataFormat::AkomaNtoso, &AKN.replace(from, to));
        assert!(parsed.entries.is_empty(), "{from} -> {to}");
        assert_eq!(parsed.errors.len(), 1);
    }
}

#[cfg(feature = "akoma-ntoso")]
#[test]
fn this_crates_akoma_ntoso_export_is_read_back() {
    let xml = akoma_ntoso::export_statute(&entry("S-1", "An Act")).expect("export");
    let parsed = parse(GovernmentDataFormat::AkomaNtoso, &xml);
    assert_eq!(parsed.errors, Vec::<String>::new());
    assert_eq!(parsed.entries[0].statute.id, "S-1");
    assert_eq!(parsed.entries[0].statute.title, "An Act");
    assert_eq!(parsed.entries[0].jurisdiction, "JP");
}

fn run(importer: &BulkImporter, registry: &mut StatuteRegistry, e: StatuteEntry) -> (usize, usize) {
    let src = source("x", GovernmentDataFormat::Json);
    let result = importer.import(registry, &src, vec![e]);
    assert_eq!(result.failed, 0, "{:?}", result.errors);
    (result.imported, result.skipped)
}

#[test]
fn update_and_new_version_differ() {
    let mut registry = StatuteRegistry::new();
    registry
        .register(
            entry("S1", "Old")
                .with_tag("local")
                .with_metadata("k", "mine"),
        )
        .expect("register");
    registry
        .set_status("S1", StatuteStatus::Active)
        .expect("status");
    let mut incoming = entry("S1", "New")
        .with_tag("gov")
        .with_metadata("k", "theirs");
    incoming.effective_date = DateTime::<Utc>::from_timestamp(0, 0);

    let new_version = BulkImporter::new().with_strategy(ImportStrategy::NewVersion);
    assert_eq!(run(&new_version, &mut registry, incoming.clone()), (1, 0));
    let stored = registry.get_uncached("S1").expect("S1").clone();
    assert_eq!((stored.version, stored.statute.title.as_str()), (2, "New"));
    assert_eq!(stored.tags, ["local"], "bookkeeping is left alone");
    assert_eq!(stored.metadata["k"], "mine");
    assert_eq!(run(&new_version, &mut registry, incoming.clone()), (0, 1));

    let update = BulkImporter::new().with_strategy(ImportStrategy::Update);
    assert_eq!(run(&update, &mut registry, incoming.clone()), (1, 0));
    let stored = registry.get_uncached("S1").expect("S1").clone();
    assert_eq!(stored.version, 2, "the statute did not change");
    assert_eq!(stored.tags, ["local", "gov"]);
    assert_eq!(stored.metadata["k"], "theirs");
    assert_eq!(stored.effective_date, incoming.effective_date);
    assert_eq!(stored.status, StatuteStatus::Active, "Draft says nothing");
    assert_eq!(registry.query_by_tag("gov").len(), 1);
    assert_eq!(run(&update, &mut registry, incoming.clone()), (0, 1));
    assert_eq!(registry.list_versions("S1"), vec![1, 2]);

    // Another jurisdiction's statute does not replace this one.
    incoming.jurisdiction = "US".into();
    incoming.statute.title = "Hijacked".into();
    for importer in [&update, &new_version] {
        let src = source("x", GovernmentDataFormat::Json);
        let result = importer.import(&mut registry, &src, vec![incoming.clone()]);
        assert_eq!(result.failed, 1);
    }
    assert_eq!(registry.list_versions("S1"), vec![1, 2]);
}

#[test]
fn atomic_batches_are_stored_whole_or_not_at_all() {
    let records = || {
        vec![
            entry("A", "a"),
            entry("B", "b"),
            entry("C", "c"),
            entry("", "no id"),
            entry("D", "d"),
        ]
    };
    let src = source("x", GovernmentDataFormat::Json);
    let ids = |r: &StatuteRegistry| {
        let mut ids: Vec<String> = r.statutes.keys().cloned().collect();
        ids.sort();
        ids.concat()
    };
    let mut registry = StatuteRegistry::new();
    let result = BulkImporter::new()
        .with_batch_size(2)
        .with_atomic_batches(true)
        .import(&mut registry, &src, records());
    assert_eq!(ids(&registry), "ABD");
    assert_eq!((result.imported, result.failed), (3, 2));
    assert!(result.errors[0].contains("batch 2"), "{:?}", result.errors);
    assert_eq!(registry.event_count(), 3);

    let mut registry = StatuteRegistry::new();
    let result = BulkImporter::new()
        .with_batch_size(2)
        .import(&mut registry, &src, records());
    assert_eq!((ids(&registry).as_str(), result.failed), ("ABCD", 1));
}

#[test]
fn batches_are_reported_and_can_be_stopped() {
    let src = source("x", GovernmentDataFormat::Json);
    let records: Vec<_> = (0..5).map(|i| entry(&format!("S{i}"), "t")).collect();
    let mut registry = StatuteRegistry::new();
    let mut seen = Vec::new();
    let result =
        BulkImporter::new()
            .with_batch_size(2)
            .import_batches(&mut registry, &src, records, |r| {
                seen.push((r.batch, r.batches, r.imported));
                if r.batch == 2 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
    assert_eq!(seen, [(1, 3, 2), (2, 3, 4)]);
    assert_eq!((result.total_processed(), registry.count()), (4, 4));
}

#[test]
fn auto_enrichment_stores_tags_and_no_remarks() {
    let mut registry = StatuteRegistry::new();
    let importer = BulkImporter::new().with_auto_enrich(true);
    run(&importer, &mut registry, entry("P", "Criminal Penal Code"));
    run(&importer, &mut registry, entry("R", "Recipient list"));
    assert_eq!(registry.query_by_tag("criminal").len(), 1);
    let penal = registry.get_uncached("P").expect("P");
    assert!(penal.metadata.is_empty(), "{:?}", penal.metadata);
    assert!(registry.get_uncached("R").expect("R").tags.is_empty());
}

proptest! {
    /// Changed documents of every format never cause a panic.
    #[test]
    fn mutated_documents_do_not_panic(
        which in 0usize..4,
        edits in proptest::collection::vec(
            (any::<prop::sample::Index>(), any::<u8>(), any::<bool>()), 1..8),
    ) {
        let json = serde_json::to_string(&vec![entry("A", "a")]).unwrap_or_default();
        let xml = XmlConverter::to_xml(&statute("A", "a")).unwrap_or_default();
        let list = format!("<statutes>{xml}</statutes>");
        let (format, text) = [
            (GovernmentDataFormat::Json, json.as_str()),
            (GovernmentDataFormat::Csv, CSV),
            (GovernmentDataFormat::Xml, list.as_str()),
            (GovernmentDataFormat::AkomaNtoso, AKN),
        ][which];
        let mut bytes = text.as_bytes().to_vec();
        for (at, byte, delete) in edits {
            let at = at.index(bytes.len());
            if delete && bytes.len() > 1 {
                bytes.remove(at);
            } else {
                bytes[at] = byte;
            }
        }
        let _ = parse_source(&source("x", format), &bytes);
    }
}
