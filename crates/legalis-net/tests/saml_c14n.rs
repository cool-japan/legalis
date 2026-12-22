//! Exclusive XML Canonicalization against libxml2, and the parser's
//! refusals.
//!
//! The corpus in `tests/data/saml/c14n/*.xml` covers namespace
//! re-declarations, default namespaces and their undeclaration, `xml:`
//! attributes, attribute ordering, character and attribute escaping,
//! comments and processing instructions, mixed content, CDATA, Unicode and
//! line ends. Each `*.exc-with-comments` file is the output of `xmllint
//! --exc-c14n` (libxml2) for its input; the ignored test
//! `live_xmllint_agrees` regenerates them with the `xmllint` on PATH.
#![cfg(feature = "saml")]

use std::path::{Path, PathBuf};

use legalis_net::saml::SamlError;
use legalis_net::saml::xml::{ExclusiveC14n, XmlDocument, XmlLimits};

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/saml/c14n")
}

fn corpus() -> Vec<PathBuf> {
    let mut inputs: Vec<PathBuf> = std::fs::read_dir(corpus_dir())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|e| e == "xml"))
                .collect()
        })
        .unwrap_or_default();
    inputs.sort();
    inputs
}

fn ours(input: &Path) -> Vec<u8> {
    let text = std::fs::read_to_string(input).unwrap_or_default();
    match XmlDocument::parse(&text, &XmlLimits::default()) {
        Ok(doc) => doc.canonicalize(&ExclusiveC14n::new().with_comments()),
        Err(e) => format!("PARSE ERROR {e}").into_bytes(),
    }
}

#[test]
fn corpus_matches_frozen_xmllint_output() {
    let inputs = corpus();
    assert!(inputs.len() >= 16, "corpus missing: {inputs:?}");
    let mut failures = Vec::new();
    for input in inputs {
        let expected = std::fs::read(input.with_extension("exc-with-comments")).unwrap_or_default();
        let actual = ours(&input);
        if actual != expected {
            failures.push(format!(
                "{}:\n expected {:?}\n actual   {:?}",
                input.display(),
                String::from_utf8_lossy(&expected),
                String::from_utf8_lossy(&actual)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "needs xmllint on PATH; regenerates the libxml2 expectations"]
fn live_xmllint_agrees() {
    let Ok(probe) = std::process::Command::new("xmllint")
        .arg("--version")
        .output()
    else {
        eprintln!("xmllint not found; skipping");
        return;
    };
    if !probe.status.success() {
        eprintln!("xmllint not usable; skipping");
        return;
    }
    for input in corpus() {
        let output = std::process::Command::new("xmllint")
            .arg("--exc-c14n")
            .arg(&input)
            .output();
        let Ok(output) = output else {
            panic!("xmllint failed to run on {}", input.display());
        };
        assert!(
            output.status.success(),
            "xmllint refused {}",
            input.display()
        );
        assert_eq!(
            String::from_utf8_lossy(&ours(&input)),
            String::from_utf8_lossy(&output.stdout),
            "{}",
            input.display()
        );
    }
}

fn saml_error(text: &str) -> Option<SamlError> {
    XmlDocument::parse(text, &XmlLimits::default())
        .err()
        .and_then(|e| e.as_saml().cloned())
}

#[test]
fn document_type_declarations_are_refused() {
    let bomb = r#"<?xml version="1.0"?>
<!DOCTYPE lolz [
 <!ENTITY lol "lol">
 <!ENTITY lol1 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
 <!ENTITY lol2 "&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;&lol1;">
 <!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">
]>
<lolz>&lol3;</lolz>"#;
    assert_eq!(saml_error(bomb), Some(SamlError::DoctypeRefused));
    let external = r#"<?xml version="1.0"?>
<!DOCTYPE foo [ <!ENTITY xxe SYSTEM "file:///etc/passwd"> ]>
<foo>&xxe;</foo>"#;
    assert_eq!(saml_error(external), Some(SamlError::DoctypeRefused));
    let external_subset = r#"<!DOCTYPE foo SYSTEM "http://127.0.0.1:1/evil.dtd"><foo/>"#;
    assert_eq!(saml_error(external_subset), Some(SamlError::DoctypeRefused));
}

#[test]
fn undeclared_entities_are_refused() {
    let err = saml_error("<a>&nbsp;</a>");
    assert!(
        matches!(
            err,
            Some(SamlError::EntityRefused { .. } | SamlError::Xml { .. })
        ),
        "{err:?}"
    );
}

#[test]
fn namespace_errors_are_refused() {
    for bad in [
        "<p:a/>",
        r#"<a xmlns:p=""/>"#,
        r#"<a xmlns:xml="urn:other"/>"#,
        r#"<a xmlns:p="http://www.w3.org/XML/1998/namespace"/>"#,
        r#"<a xmlns:xmlns="urn:x"/>"#,
        r#"<a xmlns:p="urn:p" xmlns:q="urn:p" p:x="1" q:x="2"/>"#,
        r#"<a xmlns:p="relative/uri"/>"#,
        "<a:b:c xmlns:a=\"urn:a\"/>",
        "<a q:x=\"1\"/>",
    ] {
        assert!(
            matches!(saml_error(bad), Some(SamlError::Xml { .. })),
            "accepted {bad}: {:?}",
            saml_error(bad)
        );
    }
}

#[test]
fn only_utf8_xml_1_0_is_accepted() {
    assert!(matches!(
        saml_error(r#"<?xml version="1.0" encoding="ISO-8859-1"?><a/>"#),
        Some(SamlError::Unsupported { .. })
    ));
    assert!(saml_error(r#"<?xml version="1.1"?><a/>"#).is_some());
    assert!(saml_error("\u{FEFF}<a/>").is_none());
}

#[test]
fn malformed_documents_are_refused() {
    for bad in [
        "",
        "<a>",
        "<a></b>",
        "<a/><b/>",
        "text<a/>",
        "<a><!-- a -- b --></a>",
        "<a>&#0;</a>",
        "<a x='1' x='2'/>",
        "<a>]]></a>",
        "<a>&amp</a>",
    ] {
        assert!(saml_error(bad).is_some(), "accepted {bad:?}");
    }
}

#[test]
fn limits_are_enforced() {
    let deep = format!("{}{}", "<a>".repeat(100), "</a>".repeat(100));
    assert!(matches!(
        saml_error(&deep),
        Some(SamlError::LimitExceeded { .. } | SamlError::Xml { .. })
    ));
    let limits = XmlLimits::default().max_bytes(10);
    assert!(XmlDocument::parse("<a>0123456789</a>", &limits).is_err());
    let many_attributes: String = (0..100).map(|i| format!(" a{i}=\"1\"")).collect();
    assert!(matches!(
        saml_error(&format!("<a{many_attributes}/>")),
        Some(SamlError::LimitExceeded { .. })
    ));
    let limits = XmlLimits::default().max_nodes(5);
    assert!(XmlDocument::parse("<a><b/><b/><b/><b/><b/><b/></a>", &limits).is_err());
}

#[test]
fn subtree_canonicalization_carries_ancestor_namespaces() {
    let doc = XmlDocument::parse(
        r#"<r xmlns="urn:d" xmlns:a="urn:a" xmlns:b="urn:b"><a:x ID="i1" b:y="1"><z/></a:x></r>"#,
        &XmlLimits::default(),
    );
    let Ok(doc) = doc else {
        panic!("parse failed: {doc:?}");
    };
    let canonical = doc.canonicalize_element("i1", &ExclusiveC14n::new());
    assert_eq!(
        canonical
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned()),
        Some(
            r#"<a:x xmlns:a="urn:a" xmlns:b="urn:b" ID="i1" b:y="1"><z xmlns="urn:d"></z></a:x>"#
                .to_string()
        )
    );
    let inclusive =
        doc.canonicalize_element("i1", &ExclusiveC14n::new().inclusive_prefixes("#default"));
    assert_eq!(
        inclusive
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned()),
        Some(
            r#"<a:x xmlns="urn:d" xmlns:a="urn:a" xmlns:b="urn:b" ID="i1" b:y="1"><z></z></a:x>"#
                .to_string()
        )
    );
}

/// Canonicalization is linear in the size of the document, however many
/// namespace declarations are in scope: many declarations on a deep chain
/// of ancestors above many leaves costs about as much as parsing it (the
/// copy of the whole scope per element made it cost seconds).
#[test]
fn canonicalization_cost_does_not_grow_with_the_declarations_in_scope() {
    let mut text = String::from("<root>");
    for depth in 0..56 {
        text.push_str(&format!("<n{depth}"));
        for k in 0..32 {
            text.push_str(&format!(" xmlns:p{k}=\"urn:x:{depth}:{k}\""));
        }
        text.push('>');
    }
    for _ in 0..19_000 {
        text.push_str("<p3:e/>");
    }
    for depth in (0..56).rev() {
        text.push_str(&format!("</n{depth}>"));
    }
    text.push_str("</root>");
    let limits = XmlLimits::default().max_depth(80);
    let start = std::time::Instant::now();
    let document = XmlDocument::parse(&text, &limits);
    let parse_time = start.elapsed();
    let Ok(document) = document else {
        panic!("the document did not parse: {:?}", document.err());
    };
    let start = std::time::Instant::now();
    let canonical = document.canonicalize(&ExclusiveC14n::new().inclusive_prefixes("p0 p1 p2"));
    let c14n_time = start.elapsed();
    assert!(!canonical.is_empty());
    assert!(
        c14n_time < parse_time * 5 + std::time::Duration::from_millis(200),
        "canonicalization took {c14n_time:?}, parsing {parse_time:?}"
    );
}
