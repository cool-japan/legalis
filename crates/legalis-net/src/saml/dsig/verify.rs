//! Verification of one enveloped XML Signature over one element.
//!
//! The order of the steps is what makes the result trustworthy:
//!
//! 1. `SignedInfo` is canonicalized (exclusive canonicalization only) and
//!    its `SignatureValue` verified with the configured certificates (a
//!    `KeyInfo` certificate only selects among them);
//! 2. the canonical `SignedInfo` octets are parsed again, and the
//!    reference, transforms, digest method and digest value are read from
//!    that re-parse, so nothing unsigned decides what is digested;
//! 3. the reference must be the bare-name `#ID` of the element that
//!    contains the signature, and that identifier must be unique in the
//!    document; the transforms must be exactly the enveloped-signature
//!    transform followed by exclusive canonicalization;
//! 4. the signed element is canonicalized without the signature, its
//!    digest compared, and those canonical octets are parsed again: the
//!    caller receives that re-parse, never the original tree.

use crate::saml::codec::{decode_base64, ecdsa_fixed_to_der};
use crate::saml::error::SamlError;
use crate::saml::xml::XmlLimits;
use crate::saml::xml::c14n::{C14nOptions, canonicalize_element};
use crate::saml::xml::names::{DSIG_NS, EXC_C14N_NS};
use crate::saml::xml::parse::parse;
use crate::saml::xml::tree::{Document, Element, NodeId, NodeKind};
use crate::saml::xml::{find_by_id, parse_prefix_list};
use crate::x509::{Certificate, EcCurve, PublicKeyAlgorithm};

use super::algorithms::{
    DigestMethod, ENVELOPED_SIGNATURE, EXC_C14N, EXC_C14N_WITH_COMMENTS, XmlSignatureAlgorithm,
    XmlSignaturePolicy,
};

/// Most certificates a `KeyInfo` may carry.
const MAX_KEYINFO_CERTIFICATES: usize = 8;
/// Largest base64 signature or digest value accepted.
const MAX_VALUE_BASE64: usize = 16 * 1024;
/// Largest base64 certificate accepted in `KeyInfo`.
const MAX_CERTIFICATE_BASE64: usize = 64 * 1024;

/// Most nodes (elements, text, comments) in a `SignedInfo` subtree; a
/// single-reference signature has about 20.
const MAX_SIGNED_INFO_NODES: usize = 64;
/// Most bytes of `SignedInfo`, in the source and once canonicalized.
const MAX_SIGNED_INFO_BYTES: usize = 8 * 1024;

/// Refuse a `SignedInfo` larger than a single-reference signature needs:
/// at most [`MAX_SIGNED_INFO_NODES`] nodes and [`MAX_SIGNED_INFO_BYTES`]
/// bytes of source, checked by a walk that stops at the first excess.
fn bound_signed_info(document: &Document, signed_info: NodeId) -> Result<(), SamlError> {
    let source_len = document
        .nodes
        .get(signed_info)
        .map_or(0, |node| node.span.len());
    if source_len > MAX_SIGNED_INFO_BYTES {
        return Err(SamlError::limit(
            "bytes of SignedInfo",
            MAX_SIGNED_INFO_BYTES,
        ));
    }
    let mut pending = vec![signed_info];
    let mut count = 0_usize;
    while let Some(id) = pending.pop() {
        count += 1;
        if count > MAX_SIGNED_INFO_NODES {
            return Err(SamlError::limit(
                "nodes in SignedInfo",
                MAX_SIGNED_INFO_NODES,
            ));
        }
        if let Some(element) = document.element(id) {
            pending.extend(element.children.iter().copied());
        }
    }
    Ok(())
}

/// The result of a successful verification.
#[derive(Debug, Clone)]
pub(crate) struct Verified {
    /// The signed element as canonicalized and digested (without the
    /// enveloped signature), parsed again; its root is the signed element.
    pub(crate) document: Document,
    /// Those canonical octets.
    pub(crate) canonical: Vec<u8>,
    /// Index of the configured certificate whose key verified.
    pub(crate) signer: usize,
    pub(crate) algorithm: XmlSignatureAlgorithm,
    pub(crate) digest: DigestMethod,
}

fn dsig_children(document: &Document, id: NodeId) -> Result<Vec<(NodeId, &Element)>, SamlError> {
    let element = document
        .element(id)
        .ok_or_else(|| SamlError::signature_structure("not an element"))?;
    let mut children = Vec::new();
    for &child in &element.children {
        match document.nodes.get(child).map(|node| &node.kind) {
            Some(NodeKind::Element(e)) => children.push((child, e)),
            Some(NodeKind::Text(text)) if text.trim_matches([' ', '\t', '\n', '\r']).is_empty() => {
            }
            Some(NodeKind::Comment(_)) => {}
            _ => {
                return Err(SamlError::signature_structure(format!(
                    "unexpected content in {}",
                    element.local
                )));
            }
        }
    }
    Ok(children)
}

fn expect<'d>(
    children: &[(NodeId, &'d Element)],
    index: usize,
    namespace: &str,
    local: &str,
) -> Result<(NodeId, &'d Element), SamlError> {
    match children.get(index) {
        Some(&(id, element)) if element.is(namespace, local) => Ok((id, element)),
        _ => Err(SamlError::signature_structure(format!("expected {local}"))),
    }
}

fn algorithm_attribute(element: &Element) -> Result<&str, SamlError> {
    element.attribute("Algorithm").ok_or_else(|| {
        SamlError::signature_structure(format!("{} without Algorithm", element.local))
    })
}

/// Parse a canonicalization method (`CanonicalizationMethod` or a
/// `Transform` naming one): exclusive canonicalization with an optional
/// `InclusiveNamespaces`.
fn exclusive_c14n(
    document: &Document,
    id: NodeId,
    element: &Element,
) -> Result<(bool, Vec<Option<String>>), SamlError> {
    let algorithm = algorithm_attribute(element)?;
    let with_comments = match algorithm {
        EXC_C14N => false,
        EXC_C14N_WITH_COMMENTS => true,
        other => {
            return Err(SamlError::algorithm(
                other,
                "only exclusive canonicalization is accepted",
            ));
        }
    };
    let children = dsig_children(document, id)?;
    let inclusive = match children.as_slice() {
        [] => Vec::new(),
        [(_, child)] if child.is(EXC_C14N_NS, "InclusiveNamespaces") => {
            parse_prefix_list(child.attribute("PrefixList").unwrap_or(""))
        }
        _ => {
            return Err(SamlError::signature_structure(
                "unexpected parameters of exclusive canonicalization",
            ));
        }
    };
    Ok((with_comments, inclusive))
}

/// The single `ds:Signature` child of `element`, if any.
pub(crate) fn signature_child(
    document: &Document,
    element: NodeId,
) -> Result<Option<NodeId>, SamlError> {
    let mut found = None;
    for (child, child_element) in document.child_elements(element) {
        if child_element.is(DSIG_NS, "Signature") {
            if found.is_some() {
                return Err(SamlError::signature_structure(
                    "an element carries two signatures",
                ));
            }
            found = Some(child);
        }
    }
    Ok(found)
}

/// Certificates named in `KeyInfo` (DER), when it carries any.
fn keyinfo_certificates(document: &Document, key_info: NodeId) -> Result<Vec<Vec<u8>>, SamlError> {
    let mut certificates = Vec::new();
    for (data_id, data) in dsig_children(document, key_info)? {
        if !data.is(DSIG_NS, "X509Data") {
            // KeyName, KeyValue and others never establish trust and are
            // not used to select a key.
            continue;
        }
        for (cert_id, cert) in dsig_children(document, data_id)? {
            if cert.is(DSIG_NS, "X509Certificate") {
                if certificates.len() >= MAX_KEYINFO_CERTIFICATES {
                    return Err(SamlError::limit(
                        "certificates in KeyInfo",
                        MAX_KEYINFO_CERTIFICATES,
                    ));
                }
                let text = document
                    .simple_text(cert_id)
                    .ok_or_else(|| SamlError::signature_structure("X509Certificate with markup"))?;
                certificates.push(decode_base64(
                    &text,
                    "X509Certificate",
                    MAX_CERTIFICATE_BASE64,
                )?);
            }
        }
    }
    Ok(certificates)
}

fn verify_with(
    certificate: &Certificate,
    algorithm: XmlSignatureAlgorithm,
    policy: &XmlSignaturePolicy,
    message: &[u8],
    value: &[u8],
) -> Result<(), SamlError> {
    let key = certificate.public_key();
    let converted;
    let signature = if algorithm.is_ecdsa() {
        let field_len = match key.algorithm() {
            PublicKeyAlgorithm::Ec(EcCurve::P256) => 32,
            PublicKeyAlgorithm::Ec(EcCurve::P384) => 48,
            PublicKeyAlgorithm::Ec(EcCurve::P521) => 66,
            _ => return Err(SamlError::SignatureInvalid),
        };
        converted = ecdsa_fixed_to_der(value, field_len)?;
        converted.as_slice()
    } else {
        value
    };
    certificate
        .verify_signature_with(algorithm.x509(), message, signature, &policy.x509_policy())
        .map_err(|error| match error.as_x509() {
            Some(crate::x509::X509Error::AlgorithmRefused { reason }) => {
                SamlError::algorithm(algorithm.uri(), reason.clone())
            }
            _ => SamlError::SignatureInvalid,
        })
}

/// Verify the enveloped signature `signature` (a child of `signed`) with
/// one of `certificates`.
pub(crate) fn verify_enveloped(
    document: &Document,
    signed: NodeId,
    signature: NodeId,
    certificates: &[Certificate],
    policy: &XmlSignaturePolicy,
    limits: &XmlLimits,
) -> Result<Verified, SamlError> {
    if document.parent(signature) != Some(signed) {
        return Err(SamlError::signature_structure(
            "the signature is not a child of the signed element",
        ));
    }
    let signed_element = document
        .element(signed)
        .ok_or_else(|| SamlError::signature_structure("the signed node is not an element"))?;

    // Signature: SignedInfo, SignatureValue, KeyInfo? and nothing else (no
    // Object: nothing may hide inside the signature).
    let parts = dsig_children(document, signature)?;
    let (signed_info_id, _) = expect(&parts, 0, DSIG_NS, "SignedInfo")?;
    let (value_id, _) = expect(&parts, 1, DSIG_NS, "SignatureValue")?;
    let key_info = match parts.get(2) {
        Some(&(id, element)) if element.is(DSIG_NS, "KeyInfo") => Some(id),
        Some(_) => {
            return Err(SamlError::signature_structure(
                "unexpected element in Signature (Object is not accepted)",
            ));
        }
        None => None,
    };
    if parts.len() > 3 || (key_info.is_none() && parts.len() > 2) {
        return Err(SamlError::signature_structure(
            "unexpected element in Signature (Object is not accepted)",
        ));
    }

    // Step 1: canonicalize SignedInfo with the method it names, verify.
    // Nothing is canonicalized before the shape and the size of SignedInfo
    // are known to be those of a single-reference signature, so the work
    // done for an unauthenticated message stays small.
    bound_signed_info(document, signed_info_id)?;
    let info_parts = dsig_children(document, signed_info_id)?;
    if info_parts.len() != 3 {
        return Err(SamlError::reference(format!(
            "exactly one Reference is accepted, found {}",
            info_parts.len().saturating_sub(2)
        )));
    }
    expect(&info_parts, 2, DSIG_NS, "Reference")?;
    let (c14n_id, c14n_element) = expect(&info_parts, 0, DSIG_NS, "CanonicalizationMethod")?;
    let (with_comments, inclusive) = exclusive_c14n(document, c14n_id, c14n_element)?;
    let (method_id, method) = expect(&info_parts, 1, DSIG_NS, "SignatureMethod")?;
    if !dsig_children(document, method_id)?.is_empty() {
        return Err(SamlError::signature_structure(
            "SignatureMethod parameters are not accepted",
        ));
    }
    let algorithm = XmlSignatureAlgorithm::from_uri(algorithm_attribute(method)?)?;
    policy.check_signature(algorithm)?;
    let signed_info_octets = canonicalize_element(
        document,
        signed_info_id,
        &C14nOptions {
            with_comments,
            inclusive: inclusive.clone(),
            exclude: None,
        },
    );
    if signed_info_octets.len() > MAX_SIGNED_INFO_BYTES {
        return Err(SamlError::limit(
            "bytes of canonical SignedInfo",
            MAX_SIGNED_INFO_BYTES,
        ));
    }
    let value_text = document
        .simple_text(value_id)
        .ok_or_else(|| SamlError::signature_structure("SignatureValue with markup"))?;
    let value = decode_base64(&value_text, "SignatureValue", MAX_VALUE_BASE64)?;

    let named = match key_info {
        Some(key_info) => keyinfo_certificates(document, key_info)?,
        None => Vec::new(),
    };
    let candidates: Vec<usize> = if named.is_empty() {
        (0..certificates.len()).collect()
    } else {
        let selected: Vec<usize> = certificates
            .iter()
            .enumerate()
            .filter(|(_, certificate)| {
                named
                    .iter()
                    .any(|der| der.as_slice() == certificate.as_der())
            })
            .map(|(index, _)| index)
            .collect();
        if selected.is_empty() {
            return Err(SamlError::KeyNotTrusted);
        }
        selected
    };
    if candidates.is_empty() {
        return Err(SamlError::KeyNotTrusted);
    }
    let mut signer = None;
    let mut last_error = SamlError::SignatureInvalid;
    for index in candidates {
        let Some(certificate) = certificates.get(index) else {
            continue;
        };
        match verify_with(certificate, algorithm, policy, &signed_info_octets, &value) {
            Ok(()) => {
                signer = Some(index);
                break;
            }
            Err(error @ SamlError::AlgorithmRefused { .. }) => last_error = error,
            Err(_) => {}
        }
    }
    let signer = signer.ok_or(last_error)?;

    // Step 2: read the reference from the signed octets only.
    let signed_info_text = String::from_utf8(signed_info_octets)
        .map_err(|_| SamlError::signature_structure("canonical SignedInfo is not UTF-8"))?;
    let info = parse(&signed_info_text, limits, &[])?;
    let info_root = info.root;
    let info_parts = dsig_children(&info, info_root)?;
    if !info
        .element(info_root)
        .is_some_and(|e| e.is(DSIG_NS, "SignedInfo"))
    {
        return Err(SamlError::signature_structure(
            "SignedInfo changed on re-parse",
        ));
    }
    let (c14n_again_id, c14n_again) = expect(&info_parts, 0, DSIG_NS, "CanonicalizationMethod")?;
    if exclusive_c14n(&info, c14n_again_id, c14n_again)? != (with_comments, inclusive) {
        return Err(SamlError::signature_structure(
            "CanonicalizationMethod changed on re-parse",
        ));
    }
    let (_, method_again) = expect(&info_parts, 1, DSIG_NS, "SignatureMethod")?;
    if XmlSignatureAlgorithm::from_uri(algorithm_attribute(method_again)?)? != algorithm {
        return Err(SamlError::signature_structure(
            "SignatureMethod changed on re-parse",
        ));
    }
    if info_parts.len() != 3 {
        return Err(SamlError::reference(format!(
            "exactly one Reference is accepted, found {}",
            info_parts.len().saturating_sub(2)
        )));
    }
    let (reference_id, reference) = expect(&info_parts, 2, DSIG_NS, "Reference")?;

    // Step 3: the reference names the signature's parent, uniquely.
    let uri = reference.attribute("URI").ok_or_else(|| {
        SamlError::reference("a Reference without URI (an external or implicit reference)")
    })?;
    let target = uri
        .strip_prefix('#')
        .filter(|id| !id.is_empty() && !id.starts_with("xpointer("))
        .ok_or_else(|| SamlError::reference("only a same-document #ID reference is accepted"))?;
    let own_id = signed_element
        .attribute("ID")
        .ok_or_else(|| SamlError::reference("the signed element has no ID"))?;
    if target != own_id {
        return Err(SamlError::reference(
            "the reference does not name the element that contains the signature",
        ));
    }
    if find_by_id(document, target)? != signed {
        return Err(SamlError::reference(
            "the reference resolves to another element",
        ));
    }

    let reference_parts = dsig_children(&info, reference_id)?;
    let (transforms_id, _) = expect(&reference_parts, 0, DSIG_NS, "Transforms")?;
    let (_, digest_method) = expect(&reference_parts, 1, DSIG_NS, "DigestMethod")?;
    let (digest_value_id, _) = expect(&reference_parts, 2, DSIG_NS, "DigestValue")?;
    if reference_parts.len() != 3 {
        return Err(SamlError::signature_structure(
            "unexpected element in Reference",
        ));
    }
    let transforms = dsig_children(&info, transforms_id)?;
    let reference_inclusive = match transforms.as_slice() {
        [(_, first), (second_id, second)]
            if first.is(DSIG_NS, "Transform") && second.is(DSIG_NS, "Transform") =>
        {
            if algorithm_attribute(first)? != ENVELOPED_SIGNATURE {
                return Err(SamlError::algorithm(
                    algorithm_attribute(first)?,
                    "the first transform must be enveloped-signature",
                ));
            }
            // A bare-name reference yields a node-set without comments,
            // so WithComments changes nothing here (XML Signature 4.4.3.3).
            let (_, inclusive) = exclusive_c14n(&info, *second_id, second)?;
            inclusive
        }
        [(_, only)] if only.is(DSIG_NS, "Transform") => {
            let algorithm = algorithm_attribute(only)?;
            return Err(SamlError::algorithm(
                algorithm,
                "the transforms must be enveloped-signature then exclusive canonicalization",
            ));
        }
        other => {
            for (_, transform) in other {
                if let Some(algorithm) = transform.attribute("Algorithm")
                    && algorithm != ENVELOPED_SIGNATURE
                    && algorithm != EXC_C14N
                    && algorithm != EXC_C14N_WITH_COMMENTS
                {
                    return Err(SamlError::algorithm(algorithm, "transform not accepted"));
                }
            }
            return Err(SamlError::signature_structure(
                "the transforms must be enveloped-signature then exclusive canonicalization",
            ));
        }
    };
    let digest = DigestMethod::from_uri(algorithm_attribute(digest_method)?)?;
    policy.check_digest(digest)?;
    let digest_text = info
        .simple_text(digest_value_id)
        .ok_or_else(|| SamlError::signature_structure("DigestValue with markup"))?;
    let expected = decode_base64(&digest_text, "DigestValue", MAX_VALUE_BASE64)?;

    // Step 4: digest the element as the transforms say, and keep exactly
    // those octets.
    let canonical = canonicalize_element(
        document,
        signed,
        &C14nOptions {
            with_comments: false,
            inclusive: reference_inclusive,
            exclude: Some(signature),
        },
    );
    let actual = digest.digest(&canonical)?;
    if !crate::saml::codec::constant_time_eq(&actual, &expected) {
        return Err(SamlError::DigestMismatch);
    }
    let text = std::str::from_utf8(&canonical)
        .map_err(|_| SamlError::signature_structure("canonical element is not UTF-8"))?;
    let verified = parse(text, limits, &[])?;
    Ok(Verified {
        document: verified,
        canonical,
        signer,
        algorithm,
        digest,
    })
}
