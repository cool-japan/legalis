use super::*;
use proptest::prelude::*;
use std::collections::BTreeSet;

fn triple(s: &str, p: &str, object: RdfValue) -> Triple {
    Triple {
        subject: s.to_string(),
        predicate: p.to_string(),
        object,
    }
}

/// The statements as canonical N-Triples lines.
fn lines(triples: &[Triple]) -> BTreeSet<String> {
    let prefixes = PrefixMap::new(&Namespaces::default()).expect("prefixes");
    triples
        .iter()
        .map(|t| prefixes.to_model(t).expect("term").to_string())
        .collect()
}

fn sample() -> Vec<Triple> {
    let s = "https://example.org/legalis/statute/1";
    vec![
        triple(s, "rdf:type", RdfValue::Uri("legalis:Statute".into())),
        triple(s, "rdf:type", RdfValue::Uri("eli:LegalResource".into())),
        triple(
            s,
            "eli:title",
            RdfValue::lang_string("民法 \"§1\"\r\n<x>&", "ja"),
        ),
        triple(s, "eli:title", RdfValue::string("  Civil\tCode \\ ")),
        triple(s, "eli:version", RdfValue::integer(-3)),
        triple(s, "legalis:hasDiscretion", RdfValue::boolean(true)),
        triple(
            s,
            "https://example.org/v?a=1#x",
            RdfValue::BlankNode("b1".into()),
        ),
        triple(
            "_:b1",
            "rdfs:label",
            RdfValue::TypedLiteral("1.5".into(), "xsd:decimal".into()),
        ),
        triple(
            "relative",
            "rdfs:seeAlso",
            RdfValue::Uri("https://example.org/v?a=1&b=2".into()),
        ),
    ]
}

/// Blank node labels are local to a document, so give them back their name.
fn relabel(mut triples: Vec<Triple>) -> Vec<Triple> {
    for t in &mut triples {
        if t.subject.starts_with("_:") {
            t.subject = "_:b1".into();
        }
        if matches!(t.object, RdfValue::BlankNode(_)) {
            t.object = RdfValue::BlankNode("b1".into());
        }
    }
    triples
}

#[test]
fn every_format_reads_back_what_it_wrote() {
    let namespaces = Namespaces::default();
    for format in RdfFormat::all_formats() {
        let text = write(format, &sample(), &namespaces).expect("write");
        let back = parse(format, &text, None).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(
            lines(&relabel(back)),
            lines(&sample()),
            "{format:?}\n{text}"
        );
    }
}

#[test]
fn output_does_not_depend_on_hashing() {
    let mut namespaces = Namespaces::default();
    for i in 0..20 {
        namespaces.add(format!("p{i}"), format!("https://example.org/{i}#"));
    }
    for format in RdfFormat::all_formats() {
        let first = write(format, &sample(), &namespaces).expect("write");
        assert_eq!(
            first,
            write(format, &sample(), &namespaces.clone()).expect("write")
        );
    }
}

#[test]
fn named_graphs_survive_trig_and_json_ld() {
    let quads = vec![
        Quad::new(sample()[2].clone()),
        Quad::in_graph("https://example.org/g/1", sample()[0].clone()),
        Quad::in_graph("https://example.org/g/2", sample()[4].clone()),
    ];
    for format in [RdfFormat::TriG, RdfFormat::JsonLd] {
        let text = write_quads(format, &quads, &Namespaces::default()).expect("write");
        let back = parse_quads(format, &text, None).expect("parse");
        let key = |quads: &[Quad]| {
            quads
                .iter()
                .map(|q| (q.graph.clone(), lines(std::slice::from_ref(&q.triple))))
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(key(&back), key(&quads), "{text}");
        assert!(parse(format, &text, None).is_err_and(|e| e.is_unsupported()));
    }
    let refused = write_quads(RdfFormat::Turtle, &quads, &Namespaces::default());
    assert!(refused.is_err_and(|e| e.is_unsupported()));
}

#[test]
fn invalid_terms_are_refused() {
    let ok = "https://example.org/s";
    let bad = [
        triple("https://example.org/a b", "rdf:type", RdfValue::string("x")),
        triple(ok, "legalis:a> <b", RdfValue::string("x")),
        triple(
            ok,
            "rdf:type",
            RdfValue::Uri("https://example.org/\">".into()),
        ),
        triple(
            ok,
            "rdfs:label",
            RdfValue::lang_string("x", "en . <a> <b> <c>"),
        ),
        triple(ok, "rdfs:label", RdfValue::BlankNode("a b".into())),
        triple(
            ok,
            "rdfs:label",
            RdfValue::TypedLiteral("1".into(), "xsd:integer .".into()),
        ),
        triple("_:a b", "rdfs:label", RdfValue::string("x")),
    ];
    for t in &bad {
        for format in RdfFormat::all_formats() {
            let result = write(format, std::slice::from_ref(t), &Namespaces::default());
            assert!(
                matches!(result, Err(LodError::InvalidUri(_))),
                "{t:?} {format:?}"
            );
        }
    }
}

#[test]
fn a_number_that_is_not_one_is_quoted() {
    let t = triple(
        "https://example.org/s",
        "eli:version",
        RdfValue::TypedLiteral("1 . <a:b> <a:c> 2".into(), "xsd:integer".into()),
    );
    let text = write(
        RdfFormat::Turtle,
        std::slice::from_ref(&t),
        &Namespaces::default(),
    )
    .expect("write");
    let back = parse(RdfFormat::Turtle, &text, None).expect("parse");
    assert_eq!(lines(&back), lines(&[t]));
}

#[test]
fn xml_refuses_what_it_cannot_hold() {
    let control = triple(
        "https://example.org/s",
        "rdfs:label",
        RdfValue::string("\u{1}"),
    );
    let predicate = triple(
        "https://example.org/s",
        "https://example.org/1",
        RdfValue::string(""),
    );
    for t in [control, predicate] {
        let result = write(
            RdfFormat::RdfXml,
            std::slice::from_ref(&t),
            &Namespaces::default(),
        );
        assert!(matches!(result, Err(LodError::SerializationError(_))));
        assert!(write(RdfFormat::Turtle, &[t], &Namespaces::default()).is_ok());
    }
}

#[test]
fn custom_prefixes_are_checked() {
    let mut namespaces = Namespaces::default();
    namespaces.add("x> . <a", "https://example.org/x#");
    assert!(PrefixMap::new(&namespaces).is_err());
    let mut namespaces = Namespaces::default();
    namespaces.add("jp", "not an iri");
    assert!(PrefixMap::new(&namespaces).is_err());
    let mut namespaces = Namespaces::default();
    namespaces.add("jp", "https://example.org/ontology-");
    let t = triple("jp:a", "jp:b", RdfValue::Uri("jp:c".into()));
    for format in RdfFormat::all_formats() {
        let text = write(format, std::slice::from_ref(&t), &namespaces).expect("write");
        let back = parse(format, &text, None).expect("parse");
        assert_eq!(
            back[0].predicate, "https://example.org/ontology-b",
            "{text}"
        );
    }
}

#[test]
fn remote_contexts_are_not_loaded() {
    let text = r#"{"@context": "https://example.org/context.jsonld", "name": "x"}"#;
    assert!(parse(RdfFormat::JsonLd, text, None).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn any_literal_survives(text in any::<String>()) {
        let t = triple("https://example.org/s", "rdfs:label", RdfValue::string(&text));
        for format in RdfFormat::all_formats() {
            match write(format, std::slice::from_ref(&t), &Namespaces::default()) {
                Ok(document) => {
                    let back = parse(format, &document, None);
                    prop_assert_eq!(back.ok(), Some(vec![Triple {
                        predicate: "http://www.w3.org/2000/01/rdf-schema#label".into(),
                        ..t.clone()
                    }]), "{:?}", format);
                }
                Err(e) => prop_assert!(format == RdfFormat::RdfXml, "{:?} {}", format, e),
            }
        }
    }

    #[test]
    fn damaged_documents_never_panic(at in any::<prop::sample::Index>(), c in any::<char>()) {
        for format in RdfFormat::all_formats() {
            let text = write(format, &sample(), &Namespaces::default()).expect("write");
            let mut chars: Vec<char> = text.chars().collect();
            let at = at.index(chars.len());
            chars[at] = c;
            let _ = parse_quads(format, &chars.iter().collect::<String>(), None);
        }
    }
}
