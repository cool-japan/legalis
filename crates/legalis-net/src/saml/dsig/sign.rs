//! Creation of enveloped XML Signatures (for signed AuthnRequests sent by
//! HTTP-POST, and for the mock identity provider of `test_util`).
//!
//! The signature uses exactly the profile the verifier accepts: one
//! bare-name reference to the element's `ID`, the enveloped-signature
//! transform followed by exclusive canonicalization, exclusive
//! canonicalization of `SignedInfo`, and the signing certificate in
//! `KeyInfo`. Every signature is verified with the certificate before it
//! is returned.

use crate::NetError;
use crate::saml::codec::{ecdsa_der_to_fixed, encode_base64, escape_attribute};
use crate::saml::error::SamlError;
use crate::saml::xml::c14n::{C14nOptions, canonicalize_element};
use crate::saml::xml::names::{DSIG_NS, SAML_NS};
use crate::saml::xml::parse::parse;
use crate::saml::xml::{XmlLimits, check_unique_ids, find_by_id};
use crate::x509::{Certificate, EcCurve, PublicKeyAlgorithm, RawSigner};

use super::algorithms::{
    DigestMethod, ENVELOPED_SIGNATURE, EXC_C14N, XmlSignatureAlgorithm, XmlSignaturePolicy,
};
use super::verify::{signature_child, verify_enveloped};

/// A document ready to be signed: the canonical `SignedInfo` to sign and
/// where the signature goes.
#[derive(Debug, Clone)]
pub(crate) struct Prepared {
    xml: String,
    id: String,
    insert_at: usize,
    signed_info: String,
    to_sign: Vec<u8>,
    algorithm: XmlSignatureAlgorithm,
    certificate: Certificate,
}

impl Prepared {
    /// The octets to sign (canonical `SignedInfo`).
    pub(crate) fn to_sign(&self) -> &[u8] {
        &self.to_sign
    }
}

/// The digest that goes with a signature method.
pub(crate) fn digest_for(algorithm: XmlSignatureAlgorithm) -> DigestMethod {
    match algorithm {
        XmlSignatureAlgorithm::RsaSha384
        | XmlSignatureAlgorithm::RsaPssSha384
        | XmlSignatureAlgorithm::EcdsaSha384 => DigestMethod::Sha384,
        XmlSignatureAlgorithm::RsaSha512 | XmlSignatureAlgorithm::RsaPssSha512 => {
            DigestMethod::Sha512
        }
        _ => DigestMethod::Sha256,
    }
}

/// Prepare an enveloped signature over the element whose `ID` is `id`.
/// The signature is inserted after the element's `saml:Issuer` child when
/// it starts with one, else as its first child.
pub(crate) fn prepare(
    xml: &str,
    id: &str,
    algorithm: XmlSignatureAlgorithm,
    digest: DigestMethod,
    certificate: &Certificate,
    limits: &XmlLimits,
) -> Result<Prepared, SamlError> {
    if matches!(algorithm, XmlSignatureAlgorithm::LegacyRsaSha1)
        || digest == DigestMethod::LegacySha1
    {
        return Err(SamlError::algorithm(
            algorithm.uri(),
            "SHA-1 is never used for signing",
        ));
    }
    let document = parse(xml, limits, &[])?;
    check_unique_ids(&document)?;
    let element = find_by_id(&document, id)?;
    if signature_child(&document, element)?.is_some() {
        return Err(SamlError::signature_structure(
            "the element is already signed",
        ));
    }
    let children = &document
        .element(element)
        .ok_or_else(|| SamlError::signature_structure("not an element"))?
        .children;
    let first = children
        .first()
        .and_then(|&child| document.nodes.get(child))
        .ok_or_else(|| SamlError::signature_structure("cannot sign an element without content"))?;
    let insert_at = match document.child_elements(element).next() {
        Some((issuer, e)) if e.is(SAML_NS, "Issuer") => document
            .nodes
            .get(issuer)
            .map_or(first.span.start, |node| node.span.end),
        _ => first.span.start,
    };
    let canonical = canonicalize_element(&document, element, &C14nOptions::default());
    let digest_value = encode_base64(&digest.digest(&canonical)?);
    let signed_info = format!(
        "<ds:SignedInfo><ds:CanonicalizationMethod Algorithm=\"{EXC_C14N}\"/>\
         <ds:SignatureMethod Algorithm=\"{}\"/>\
         <ds:Reference URI=\"#{}\"><ds:Transforms>\
         <ds:Transform Algorithm=\"{ENVELOPED_SIGNATURE}\"/>\
         <ds:Transform Algorithm=\"{EXC_C14N}\"/></ds:Transforms>\
         <ds:DigestMethod Algorithm=\"{}\"/>\
         <ds:DigestValue>{digest_value}</ds:DigestValue></ds:Reference></ds:SignedInfo>",
        algorithm.uri(),
        escape_attribute(id),
        digest.uri()
    );
    // SignedInfo's canonical form depends only on the prefixes it uses
    // (all `ds`), so it can be computed outside the document.
    let probe = format!("<ds:Signature xmlns:ds=\"{DSIG_NS}\">{signed_info}</ds:Signature>");
    let probe_document = parse(&probe, limits, &[])?;
    let info = probe_document
        .child_elements(probe_document.root)
        .next()
        .map(|(id, _)| id)
        .ok_or_else(|| SamlError::signature_structure("SignedInfo missing"))?;
    let to_sign = canonicalize_element(&probe_document, info, &C14nOptions::default());
    Ok(Prepared {
        xml: xml.to_string(),
        id: id.to_string(),
        insert_at,
        signed_info,
        to_sign,
        algorithm,
        certificate: certificate.clone(),
    })
}

/// Insert the signature made over [`Prepared::to_sign`] (in the form a
/// [`RawSigner`] returns: DER for ECDSA) and check it.
pub(crate) fn finish(
    prepared: Prepared,
    raw_signature: &[u8],
    limits: &XmlLimits,
) -> Result<String, SamlError> {
    let value = if prepared.algorithm.is_ecdsa() {
        let field_len = match prepared.certificate.public_key().algorithm() {
            PublicKeyAlgorithm::Ec(EcCurve::P256) => 32,
            PublicKeyAlgorithm::Ec(EcCurve::P384) => 48,
            PublicKeyAlgorithm::Ec(EcCurve::P521) => 66,
            _ => {
                return Err(SamlError::algorithm(
                    prepared.algorithm.uri(),
                    "the certificate does not hold an elliptic-curve key",
                ));
            }
        };
        ecdsa_der_to_fixed(raw_signature, field_len)?
    } else {
        raw_signature.to_vec()
    };
    let signature = format!(
        "<ds:Signature xmlns:ds=\"{DSIG_NS}\">{}<ds:SignatureValue>{}</ds:SignatureValue>\
         <ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data>\
         </ds:KeyInfo></ds:Signature>",
        prepared.signed_info,
        encode_base64(&value),
        encode_base64(prepared.certificate.as_der())
    );
    let mut signed = String::with_capacity(prepared.xml.len() + signature.len());
    signed.push_str(prepared.xml.get(..prepared.insert_at).unwrap_or_default());
    signed.push_str(&signature);
    signed.push_str(prepared.xml.get(prepared.insert_at..).unwrap_or_default());

    // Self-check: the result must verify with the certificate.
    let document = parse(&signed, limits, &[])?;
    let element = find_by_id(&document, &prepared.id)?;
    let signature_node = signature_child(&document, element)?
        .ok_or_else(|| SamlError::signature_structure("signature not inserted"))?;
    verify_enveloped(
        &document,
        element,
        signature_node,
        std::slice::from_ref(&prepared.certificate),
        &XmlSignaturePolicy::default(),
        limits,
    )
    .map_err(|_| SamlError::SignatureInvalid)?;
    Ok(signed)
}

/// Sign the element whose `ID` is `id` with `signer` (whose key must
/// belong to `certificate`).
///
/// # Errors
///
/// [`SamlError::AlgorithmRefused`] when the signer's algorithm has no XML
/// Signature method this module offers (Ed25519, ML-DSA), the signer's
/// errors, and [`SamlError::SignatureInvalid`] when the signature does not
/// verify with `certificate`.
pub(crate) async fn sign_enveloped(
    xml: &str,
    id: &str,
    signer: &dyn RawSigner,
    certificate: &Certificate,
    limits: &XmlLimits,
) -> Result<String, NetError> {
    let algorithm =
        XmlSignatureAlgorithm::from_x509(signer.signature_algorithm()).ok_or_else(|| {
            SamlError::algorithm(
                signer.signature_algorithm().oid(),
                "XML Signature offers no method for this key",
            )
        })?;
    let prepared = prepare(
        xml,
        id,
        algorithm,
        digest_for(algorithm),
        certificate,
        limits,
    )?;
    let raw = signer.sign(prepared.to_sign()).await?;
    Ok(finish(prepared, &raw, limits)?)
}

/// A deliberately configurable signature, for the mock identity provider's
/// attacks: any reference URI, any transforms, a digest over any element,
/// inserted into any element. Nothing checks the result.
#[cfg(feature = "test-util")]
#[derive(Debug, Clone)]
pub(crate) struct Template {
    /// The `ID` of the element the signature is inserted into (after its
    /// `saml:Issuer`, or first).
    pub(crate) insert_into: String,
    /// The `Reference` `URI` attribute (`None`: no attribute).
    pub(crate) reference_uri: Option<String>,
    /// The `Transform` elements, as XML (`ds` prefix).
    pub(crate) transforms: Vec<String>,
    /// The digest method.
    pub(crate) digest: DigestMethod,
    /// The `ID` of the element whose exclusive canonical form is digested
    /// (`None`: the digest of nothing).
    pub(crate) digest_of: Option<String>,
    /// The signature method.
    pub(crate) algorithm: XmlSignatureAlgorithm,
    /// Extra XML appended inside `ds:Signature` (an `Object`, ...).
    pub(crate) extra: String,
}

#[cfg(feature = "test-util")]
impl Template {
    /// The usual signature over `id`, inserted into `id`.
    pub(crate) fn standard(id: &str, algorithm: XmlSignatureAlgorithm) -> Self {
        Self {
            insert_into: id.to_string(),
            reference_uri: Some(format!("#{id}")),
            transforms: vec![
                format!("<ds:Transform Algorithm=\"{ENVELOPED_SIGNATURE}\"/>"),
                format!("<ds:Transform Algorithm=\"{EXC_C14N}\"/>"),
            ],
            digest: digest_for(algorithm),
            digest_of: Some(id.to_string()),
            algorithm,
            extra: String::new(),
        }
    }
}

/// Sign `xml` as `template` says with `sign` (which returns the raw
/// signature: DER for ECDSA) and `certificate` in `KeyInfo`.
#[cfg(feature = "test-util")]
pub(crate) fn sign_template(
    xml: &str,
    template: &Template,
    certificate: &Certificate,
    sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, NetError>,
    limits: &XmlLimits,
) -> Result<String, NetError> {
    let document = parse(xml, limits, &[])?;
    let target = find_by_id(&document, &template.insert_into)?;
    let first = document
        .element(target)
        .and_then(|e| e.children.first())
        .and_then(|&child| document.nodes.get(child))
        .ok_or_else(|| SamlError::signature_structure("cannot sign an element without content"))?;
    let insert_at = match document.child_elements(target).next() {
        Some((issuer, e)) if e.is(SAML_NS, "Issuer") => document
            .nodes
            .get(issuer)
            .map_or(first.span.start, |node| node.span.end),
        _ => first.span.start,
    };
    let digest_value = match &template.digest_of {
        Some(id) => {
            let node = find_by_id(&document, id)?;
            template.digest.digest(&canonicalize_element(
                &document,
                node,
                &C14nOptions::default(),
            ))?
        }
        None => template.digest.digest(b"")?,
    };
    let uri = template
        .reference_uri
        .as_ref()
        .map(|uri| format!(" URI=\"{}\"", escape_attribute(uri)))
        .unwrap_or_default();
    let signed_info = format!(
        "<ds:SignedInfo><ds:CanonicalizationMethod Algorithm=\"{EXC_C14N}\"/>\
         <ds:SignatureMethod Algorithm=\"{}\"/><ds:Reference{uri}><ds:Transforms>{}</ds:Transforms>\
         <ds:DigestMethod Algorithm=\"{}\"/><ds:DigestValue>{}</ds:DigestValue></ds:Reference></ds:SignedInfo>",
        template.algorithm.uri(),
        template.transforms.concat(),
        template.digest.uri(),
        encode_base64(&digest_value)
    );
    let probe = format!("<ds:Signature xmlns:ds=\"{DSIG_NS}\">{signed_info}</ds:Signature>");
    let probe_document = parse(&probe, limits, &[])?;
    let info = probe_document
        .child_elements(probe_document.root)
        .next()
        .map(|(id, _)| id)
        .ok_or_else(|| SamlError::signature_structure("SignedInfo missing"))?;
    let to_sign = canonicalize_element(&probe_document, info, &C14nOptions::default());
    let raw = sign(&to_sign)?;
    let value = if template.algorithm.is_ecdsa() {
        let field_len = match certificate.public_key().algorithm() {
            PublicKeyAlgorithm::Ec(EcCurve::P384) => 48,
            PublicKeyAlgorithm::Ec(EcCurve::P521) => 66,
            _ => 32,
        };
        ecdsa_der_to_fixed(&raw, field_len)?
    } else {
        raw
    };
    let signature = format!(
        "<ds:Signature xmlns:ds=\"{DSIG_NS}\">{signed_info}<ds:SignatureValue>{}</ds:SignatureValue>\
         <ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data>\
         </ds:KeyInfo>{}</ds:Signature>",
        encode_base64(&value),
        encode_base64(certificate.as_der()),
        template.extra
    );
    let mut signed = String::with_capacity(xml.len() + signature.len());
    signed.push_str(xml.get(..insert_at).unwrap_or_default());
    signed.push_str(&signature);
    signed.push_str(xml.get(insert_at..).unwrap_or_default());
    Ok(signed)
}
