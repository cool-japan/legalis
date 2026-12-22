//! Property tests for every SAML parser: the XML parser and canonicalizer,
//! metadata, the redirect binding decoder and response processing never
//! panic on arbitrary input, canonicalization is idempotent, and no
//! mutation of a signed response changes what is delivered.
#![cfg(all(feature = "saml", feature = "test-util"))]

use std::sync::OnceLock;

use legalis_net::saml::xml::{ExclusiveC14n, XmlDocument, XmlLimits};
use legalis_net::saml::{IdentityProvider, InMemorySamlStore, ServiceProvider};
use legalis_net::test_util::saml::{MockIdentityProvider, ResponseSpec};
use proptest::prelude::*;

fn xml_name() -> impl Strategy<Value = String> {
    prop_oneof![Just("a"), Just("b"), Just("p:a"), Just("q:b"), Just("x")].prop_map(str::to_string)
}

/// Small well-formed documents with namespaces, attributes, text,
/// comments and processing instructions.
fn element(depth: u32) -> BoxedStrategy<String> {
    let text = "[a-z <>&\"'\t\r\n\u{e9}\u{3042}]{0,8}".prop_map(|t| {
        t.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    });
    let leaf = prop_oneof![
        text.clone(),
        "[a-z ]{0,6}".prop_map(|c| format!("<!--{c}-->")),
        "[a-z]{1,4}".prop_map(|t| format!("<?pi{t} data?>")),
    ];
    let attributes = proptest::collection::btree_map(
        prop_oneof![Just("id"), Just("k"), Just("p:k"), Just("xml:lang")],
        "[a-z&<\"\t]{0,4}".prop_map(|v| {
            v.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('"', "&quot;")
        }),
        0..3,
    );
    let declarations = proptest::collection::btree_map(
        prop_oneof![Just("xmlns"), Just("xmlns:p"), Just("xmlns:q")],
        prop_oneof![Just("urn:a"), Just("urn:b"), Just("http://example.org/")],
        0..3,
    );
    let children = if depth == 0 {
        proptest::collection::vec(leaf.boxed(), 0..3).boxed()
    } else {
        proptest::collection::vec(prop_oneof![leaf, element(depth - 1)], 0..4).boxed()
    };
    (xml_name(), declarations, attributes, children)
        .prop_map(|(name, declarations, attributes, children)| {
            let mut open = format!("<{name}");
            for (k, v) in declarations {
                open.push_str(&format!(" {k}=\"{v}\""));
            }
            for (k, v) in attributes {
                open.push_str(&format!(" {k}=\"{v}\""));
            }
            if children.is_empty() {
                format!("{open}/>")
            } else {
                format!("{open}>{}</{name}>", children.concat())
            }
        })
        .boxed()
}

struct Fixture {
    idp: MockIdentityProvider,
    sp: ServiceProvider,
    response: String,
}

fn build_fixture() -> Result<Fixture, legalis_net::NetError> {
    let idp = MockIdentityProvider::ecdsa_p256()?;
    let sp = ServiceProvider::builder(ResponseSpec::DEFAULT_SP, ResponseSpec::DEFAULT_ACS)
        .identity_provider(idp.identity_provider()?)
        .allow_unsolicited(true)
        .max_response_age(std::time::Duration::from_secs(86_400))
        .build()?;
    let response = idp.response_xml(
        &ResponseSpec::new("prop@example.org").validity(std::time::Duration::from_secs(86_400)),
    )?;
    // The unmutated response is accepted (then forgotten: each case uses
    // a fresh store).
    sp.process_post_response(
        &InMemorySamlStore::default(),
        &legalis_net_base64(&response),
        None,
    )?;
    Ok(Fixture { idp, sp, response })
}

fn fixture() -> Option<&'static Fixture> {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    Some(FIXTURE.get_or_init(|| match build_fixture() {
        Ok(fixture) => fixture,
        Err(error) => panic!("fixture: {error:?}"),
    }))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn parser_never_panics_on_arbitrary_text(text in "\\PC{0,400}") {
        let _ = XmlDocument::parse(&text, &XmlLimits::default());
    }

    #[test]
    fn parser_never_panics_on_xml_like_text(
        text in "(<[a-z:]{0,3}( [a-z:]{1,3}=\"[^\"]{0,3}\")?/?>|</[a-z:]{0,3}>|&[a-z#0-9]{0,4};|<!--|-->|<!\\[CDATA\\[|\\]\\]>|<\\?|\\?>|<!DOCTYPE|[a-z \r\n])*"
    ) {
        let _ = XmlDocument::parse(&text, &XmlLimits::default());
    }

    #[test]
    fn canonicalization_is_idempotent(root in element(3), comments in any::<bool>()) {
        let limits = XmlLimits::default();
        let root = format!("<r xmlns:p=\"urn:p\" xmlns:q=\"urn:q\">{root}</r>");
        let document = XmlDocument::parse(&root, &limits)
            .map_err(|e| TestCaseError::fail(format!("generated document refused: {e}: {root}")))?;
        {
            let options = if comments { ExclusiveC14n::new().with_comments() } else { ExclusiveC14n::new() };
            let once = document.canonicalize(&options);
            let text = String::from_utf8(once.clone()).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let again = XmlDocument::parse(&text, &limits)
                .map_err(|e| TestCaseError::fail(format!("canonical form does not parse: {e}: {text}")))?;
            prop_assert_eq!(again.canonicalize(&options), once);
        }
    }

    #[test]
    fn metadata_parser_never_panics(text in "\\PC{0,300}") {
        let _ = IdentityProvider::from_metadata(&text, None);
    }

    #[test]
    fn redirect_decoder_never_panics(query in "[A-Za-z0-9%=&+/_.-]{0,300}") {
        if let Some(fixture) = fixture() {
            let _ = fixture.idp.receive_redirect(&format!("https://idp.example/sso?{query}"), None);
            let _ = fixture.idp.receive_redirect(&format!("https://idp.example/sso?SAMLRequest={query}"), None);
        }
    }

    #[test]
    fn response_processing_never_panics(value in "[A-Za-z0-9+/= \n]{0,400}") {
        if let Some(fixture) = fixture() {
            let store = InMemorySamlStore::default();
            let _ = fixture.sp.process_post_response(&store, &value, None);
        }
    }

    #[test]
    fn no_single_mutation_changes_what_is_delivered(position in any::<prop::sample::Index>(), byte in any::<u8>()) {
        if let Some(fixture) = fixture() {
            let mut bytes = fixture.response.clone().into_bytes();
            let at = position.index(bytes.len());
            bytes[at] = byte;
            if let Ok(text) = String::from_utf8(bytes) {
                let encoded = legalis_net_base64(&text);
                let store = InMemorySamlStore::default();
                if let Ok(login) = fixture.sp.process_post_response(&store, &encoded, None) {
                    prop_assert_eq!(login.name_id().value(), "prop@example.org");
                    let map = login.attribute_map();
                    prop_assert_eq!(map.get("mail").cloned(), Some(vec!["user@example.org".to_string()]));
                    prop_assert_eq!(map.get("groups").cloned(), Some(vec!["staff".to_string(), "judges".to_string()]));
                }
            }
        }
    }
}

fn legalis_net_base64(text: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = text.as_bytes();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(TABLE[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
