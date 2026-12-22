//! The attacks the mock identity provider can produce.

use crate::NetError;
use crate::saml::test_support::{DigestMethod, Template, XmlSignatureAlgorithm};

use super::{MockIdentityProvider, ResponseSpec, SignWhat};

/// An attack on a SAML service provider. Each produces a response that a
/// correct service provider refuses (or, for the comment attacks, delivers
/// whole rather than truncated).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Attack {
    /// XML Signature wrapping 1 to 8 (Somorovsky et al., "On Breaking SAML",
    /// 2012). The genuinely signed element (the assertion, or the response
    /// with [`SignWhat::Response`]) is hidden and an unsigned element for
    /// the subject `attacker` is put where a naive processor looks:
    ///
    /// 1. the original inside the copied `Signature` element;
    /// 2. the original before the copied `Signature` (detached);
    /// 3. the evil element with the original's `ID`, before the original;
    /// 4. the original inside the evil element;
    /// 5. the evil element carrying the copied signature, the original
    ///    (unsigned copy) appended last;
    /// 6. the original inside the copied signature's `KeyInfo` (assertion)
    ///    or inside the evil assertion (response);
    /// 7. the original inside `Extensions`;
    /// 8. the original inside an `Object` of the copied signature.
    Xsw(u8),
    /// The identity provider signs the subject `NAME.evil.example`; a
    /// comment is inserted after `NAME` after signing
    /// (`NAME<!---->.evil.example`). The signature still verifies
    /// (comments are not signed); a processor that reads only the first
    /// text node would log the attacker in as `NAME`. The whole value
    /// must be delivered.
    CommentInNameId,
    /// The same with the first attribute value.
    CommentInAttributeValue,
    /// A second element with the assertion's `ID`.
    DuplicateId,
    /// A properly signed reference to another element than the one that
    /// contains the signature (the `Issuer`, given an `ID`).
    ReferenceToOtherElement,
    /// A properly signed reference to an `ID` that does not exist.
    ReferenceToNothing,
    /// A properly signed reference to an external URI.
    ExternalReference,
    /// A properly signed reference with an empty URI (the whole document).
    EmptyReference,
    /// A properly signed reference without a `URI` attribute.
    MissingReferenceUri,
    /// A properly signed reference with an XSLT transform.
    XsltTransform,
    /// A properly signed reference with an XPath transform.
    XpathTransform,
    /// A properly signed reference with a base64 transform.
    Base64Transform,
    /// A document type declaration in front of the response.
    Doctype,
    /// An internal entity expansion bomb.
    EntityBomb,
    /// An external entity.
    ExternalEntity,
    /// A signed response whose (unsigned) assertion's subject was changed
    /// after signing.
    ModifiedAfterSigning,
    /// A signature by a key that is not in the metadata, with its
    /// certificate in `KeyInfo`.
    UntrustedKeyInfo,
    /// A signature with a SHA-1 digest.
    Sha1Digest,
    /// A signature declaring `rsa-sha1`.
    Sha1Signature,
    /// Two assertions in the response (the second one unsigned).
    TwoAssertions,
    /// The signed assertion inside `Extensions`, no assertion in place.
    AssertionInExtensions,
    /// The signed assertion inside a signature `Object`.
    AssertionInObject,
}

const ATTACKER: &str = "attacker@evil.example";

fn split_signature(signed: &str) -> Result<(String, String), NetError> {
    let start = signed
        .find("<ds:Signature")
        .ok_or_else(|| NetError::protocol("no signature"))?;
    let end = signed
        .find("</ds:Signature>")
        .map(|i| i + "</ds:Signature>".len())
        .ok_or_else(|| NetError::protocol("no signature end"))?;
    let signature = signed[start..end].to_string();
    let rest = format!("{}{}", &signed[..start], &signed[end..]);
    Ok((rest, signature))
}

/// Insert `inner` right after the element's `saml:Issuer` end tag.
fn after_issuer(xml: &str, inner: &str) -> Result<String, NetError> {
    let at = xml
        .find("</saml:Issuer>")
        .map(|i| i + "</saml:Issuer>".len())
        .ok_or_else(|| NetError::protocol("no Issuer"))?;
    Ok(format!("{}{inner}{}", &xml[..at], &xml[at..]))
}

/// Insert `inner` before the closing tag `close`.
fn before_close(xml: &str, close: &str, inner: &str) -> Result<String, NetError> {
    let at = xml
        .rfind(close)
        .ok_or_else(|| NetError::protocol("no closing tag"))?;
    Ok(format!("{}{inner}{}", &xml[..at], &xml[at..]))
}

fn with_id(xml: &str, old: &str, new: &str) -> String {
    xml.replacen(&format!("ID=\"{old}\""), &format!("ID=\"{new}\""), 1)
}

fn wrapping(idp: &MockIdentityProvider, spec: &ResponseSpec, n: u8) -> Result<String, NetError> {
    let assertion_id = idp.fresh_id("a");
    let evil_id = idp.fresh_id("e");
    let response_id = idp.fresh_id("r");
    if spec.sign == SignWhat::Response {
        // The signed element is the response.
        let honest_assertion = idp.assertion_xml(spec, &assertion_id, &spec.name_id)?;
        let original = idp.sign_element(
            &idp.response_wrapper(spec, &response_id, &honest_assertion)?,
            &response_id,
        )?;
        let (_, signature) = split_signature(&original)?;
        let evil_assertion = idp.assertion_xml(spec, &evil_id, ATTACKER)?;
        let evil_response_id = idp.fresh_id("x");
        let evil = idp.response_wrapper(spec, &evil_response_id, &evil_assertion)?;
        let (unsigned_original, _) = split_signature(&original)?;
        return match n {
            1 => after_issuer(
                &evil,
                &before_close(&signature, "</ds:Signature>", &original)?,
            ),
            2 => after_issuer(&evil, &format!("{original}{signature}")),
            3 => before_close(
                &with_id(&evil, &evil_response_id, &response_id),
                "</samlp:Response>",
                &original,
            ),
            4 => before_close(&evil, "</saml:Assertion>", &original),
            5 => {
                let evil = with_id(&evil, &evil_response_id, &response_id);
                before_close(
                    &after_issuer(&evil, &signature)?,
                    "</samlp:Response>",
                    &unsigned_original,
                )
            }
            6 => after_issuer(
                &evil,
                &before_close(&signature, "</ds:KeyInfo>", &original)?,
            ),
            7 => after_issuer(
                &evil,
                &format!("<samlp:Extensions>{original}</samlp:Extensions>"),
            ),
            8 => after_issuer(
                &evil,
                &before_close(
                    &signature,
                    "</ds:Signature>",
                    &format!("<ds:Object>{original}</ds:Object>"),
                )?,
            ),
            _ => Err(NetError::invalid_request(
                "XSW arrangements are numbered 1 to 8",
            )),
        };
    }
    // The signed element is the assertion.
    let original = idp.sign_element(
        &idp.assertion_xml(spec, &assertion_id, &spec.name_id)?,
        &assertion_id,
    )?;
    let (unsigned_original, signature) = split_signature(&original)?;
    let evil = idp.assertion_xml(spec, &evil_id, ATTACKER)?;
    let body = match n {
        1 => after_issuer(
            &evil,
            &before_close(&signature, "</ds:Signature>", &original)?,
        )?,
        2 => after_issuer(&evil, &format!("{original}{signature}"))?,
        3 => format!("{}{original}", with_id(&evil, &evil_id, &assertion_id)),
        4 => before_close(&evil, "</saml:Assertion>", &original)?,
        5 => format!(
            "{}{unsigned_original}",
            after_issuer(&with_id(&evil, &evil_id, &assertion_id), &signature)?
        ),
        6 => after_issuer(
            &evil,
            &before_close(&signature, "</ds:KeyInfo>", &unsigned_original)?,
        )?,
        7 => format!("<samlp:Extensions>{original}</samlp:Extensions>{evil}"),
        8 => after_issuer(
            &evil,
            &before_close(
                &signature,
                "</ds:Signature>",
                &format!("<ds:Object>{unsigned_original}</ds:Object>"),
            )?,
        )?,
        _ => {
            return Err(NetError::invalid_request(
                "XSW arrangements are numbered 1 to 8",
            ));
        }
    };
    idp.response_wrapper(spec, &response_id, &body)
}

/// A response whose assertion carries a signature made from `template`.
fn templated(
    idp: &MockIdentityProvider,
    spec: &ResponseSpec,
    adjust: impl FnOnce(&mut Template, &str),
) -> Result<String, NetError> {
    let assertion_id = idp.fresh_id("a");
    let assertion = idp.assertion_xml(spec, &assertion_id, &spec.name_id)?;
    let mut template = Template::standard(&assertion_id, idp.algorithm());
    adjust(&mut template, &assertion_id);
    let signed = idp.sign_with(&assertion, &template)?;
    idp.response_wrapper(spec, &idp.fresh_id("r"), &signed)
}

pub(super) fn build(
    idp: &MockIdentityProvider,
    spec: &ResponseSpec,
    attack: Attack,
) -> Result<String, NetError> {
    let honest = |spec: &ResponseSpec| -> Result<String, NetError> {
        let mut clean = spec.clone();
        clean.attack = None;
        idp.response_xml(&clean)
    };
    match attack {
        Attack::Xsw(n) => wrapping(idp, spec, n),
        Attack::CommentInNameId => {
            // The identity provider signs `name.evil.example` (an account
            // the attacker registered); a comment is inserted after
            // `name` after signing, which does not change the digest.
            let mut signed = spec.clone();
            signed.attack = None;
            signed.name_id = format!("{}.evil.example", spec.name_id);
            let xml = idp.response_xml(&signed)?;
            let value = format!(
                ">{}.evil.example</saml:NameID>",
                super::escape_text(&spec.name_id)
            );
            if !xml.contains(&value) {
                return Err(NetError::protocol("NameID not found"));
            }
            Ok(xml.replacen(
                &value,
                &format!(
                    ">{}<!---->.evil.example</saml:NameID>",
                    super::escape_text(&spec.name_id)
                ),
                1,
            ))
        }
        Attack::CommentInAttributeValue => {
            let mut signed = spec.clone();
            signed.attack = None;
            let first = signed
                .attributes
                .first_mut()
                .and_then(|(_, values)| values.first_mut())
                .ok_or_else(|| NetError::invalid_request("the response has no attribute value"))?;
            let original = first.clone();
            first.push_str(".evil.example");
            let xml = idp.response_xml(&signed)?;
            let value = format!(
                ">{}.evil.example</saml:AttributeValue>",
                super::escape_text(&original)
            );
            if !xml.contains(&value) {
                return Err(NetError::protocol("attribute value not found"));
            }
            Ok(xml.replacen(
                &value,
                &format!(
                    ">{}<!-- split -->.evil.example</saml:AttributeValue>",
                    super::escape_text(&original)
                ),
                1,
            ))
        }
        Attack::DuplicateId => {
            let assertion_id = idp.fresh_id("a");
            let mut clean = spec.clone();
            clean.attack = None;
            clean.assertion_id = Some(assertion_id.clone());
            let xml = idp.response_xml(&clean)?;
            after_issuer(
                &xml,
                &format!(
                    "<samlp:Extensions><x:Dup xmlns:x=\"urn:example:dup\" ID=\"{assertion_id}\"/></samlp:Extensions>"
                ),
            )
        }
        Attack::ReferenceToOtherElement => {
            let assertion_id = idp.fresh_id("a");
            let issuer_id = idp.fresh_id("i");
            let assertion = idp
                .assertion_xml(spec, &assertion_id, &spec.name_id)?
                .replacen(
                    "<saml:Issuer>",
                    &format!("<saml:Issuer ID=\"{issuer_id}\">"),
                    1,
                );
            let mut template = Template::standard(&assertion_id, idp.algorithm());
            template.reference_uri = Some(format!("#{issuer_id}"));
            template.digest_of = Some(issuer_id);
            let signed = idp.sign_with(&assertion, &template)?;
            idp.response_wrapper(spec, &idp.fresh_id("r"), &signed)
        }
        Attack::ReferenceToNothing => templated(idp, spec, |t, _| {
            t.reference_uri = Some("#_does_not_exist".to_string());
        }),
        Attack::ExternalReference => templated(idp, spec, |t, _| {
            t.reference_uri = Some("https://evil.example/assertion.xml".to_string());
        }),
        Attack::EmptyReference => templated(idp, spec, |t, _| {
            t.reference_uri = Some(String::new());
        }),
        Attack::MissingReferenceUri => templated(idp, spec, |t, _| {
            t.reference_uri = None;
        }),
        Attack::XsltTransform => templated(idp, spec, |t, _| {
            t.transforms.insert(
                1,
                "<ds:Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xslt-19991116\">\
                 <xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\"/></ds:Transform>"
                    .to_string(),
            );
        }),
        Attack::XpathTransform => templated(idp, spec, |t, _| {
            t.transforms.insert(
                1,
                "<ds:Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xpath-19991116\">\
                 <ds:XPath>not(ancestor-or-self::ds:Signature)</ds:XPath></ds:Transform>"
                    .to_string(),
            );
        }),
        Attack::Base64Transform => templated(idp, spec, |t, _| {
            t.transforms.insert(
                1,
                "<ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>"
                    .to_string(),
            );
        }),
        Attack::Doctype => Ok(format!(
            "<!DOCTYPE samlp:Response [<!ELEMENT samlp:Response ANY>]>{}",
            honest(spec)?
        )),
        Attack::EntityBomb => {
            let xml = honest(spec)?;
            let bomb = "<!DOCTYPE samlp:Response [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;\">\
                        <!ENTITY c \"&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;\"><!ENTITY d \"&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;\">]>";
            Ok(format!(
                "{bomb}{}",
                xml.replacen("</saml:NameID>", "&d;</saml:NameID>", 1)
            ))
        }
        Attack::ExternalEntity => {
            let xml = honest(spec)?;
            Ok(format!(
                "<!DOCTYPE samlp:Response [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]>{}",
                xml.replacen("</saml:NameID>", "&xxe;</saml:NameID>", 1)
            ))
        }
        Attack::ModifiedAfterSigning => {
            let mut signed_response = spec.clone();
            signed_response.attack = None;
            signed_response.sign = SignWhat::Response;
            let xml = idp.response_xml(&signed_response)?;
            let value = format!(">{}</saml:NameID>", super::escape_text(&spec.name_id));
            Ok(xml.replacen(&value, &format!(">{ATTACKER}</saml:NameID>"), 1))
        }
        Attack::UntrustedKeyInfo => {
            let impostor = idp.impostor()?;
            let mut clean = spec.clone();
            clean.attack = None;
            impostor.response_xml(&clean)
        }
        Attack::Sha1Digest => templated(idp, spec, |t, _| {
            t.digest = DigestMethod::LegacySha1;
        }),
        Attack::Sha1Signature => {
            // The method is refused before any key is used, so the value
            // can be anything; it is a genuine RSA-SHA-256 signature
            // relabelled as rsa-sha1.
            let xml = templated(idp, spec, |_, _| {})?;
            Ok(xml.replacen(
                idp.algorithm().uri(),
                XmlSignatureAlgorithm::LegacyRsaSha1.uri(),
                1,
            ))
        }
        Attack::TwoAssertions => {
            let id = idp.fresh_id("a");
            let signed = idp.sign_element(&idp.assertion_xml(spec, &id, &spec.name_id)?, &id)?;
            let second = idp.assertion_xml(spec, &idp.fresh_id("a"), ATTACKER)?;
            idp.response_wrapper(spec, &idp.fresh_id("r"), &format!("{signed}{second}"))
        }
        Attack::AssertionInExtensions => {
            let id = idp.fresh_id("a");
            let signed = idp.sign_element(&idp.assertion_xml(spec, &id, &spec.name_id)?, &id)?;
            let response = idp.response_wrapper(spec, &idp.fresh_id("r"), "")?;
            after_issuer(
                &response,
                &format!("<samlp:Extensions>{signed}</samlp:Extensions>"),
            )
        }
        Attack::AssertionInObject => {
            let id = idp.fresh_id("a");
            let signed = idp.sign_element(&idp.assertion_xml(spec, &id, &spec.name_id)?, &id)?;
            let response_id = idp.fresh_id("r");
            let response = idp.response_wrapper(spec, &response_id, "")?;
            let mut template = Template::standard(&response_id, idp.algorithm());
            template.extra = format!("<ds:Object>{signed}</ds:Object>");
            idp.sign_with(&response, &template)
        }
    }
}
