//! Small encodings: base64 as XML Schema `base64Binary` carries it, and the
//! two ECDSA signature forms (DER `Ecdsa-Sig-Value` and the fixed `r || s`
//! of XML Signature, RFC 6931 section 2.3.6).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::asn1::{Reader, Rules, Tag, Writer};
use crate::saml::error::SamlError;

/// Decode base64 that may be wrapped over several lines (XML white space
/// between the characters is allowed; everything else is strict: standard
/// alphabet, canonical padding). `max_len` bounds the encoded size.
pub(crate) fn decode_base64(text: &str, what: &str, max_len: usize) -> Result<Vec<u8>, SamlError> {
    if text.len() > max_len {
        return Err(SamlError::limit(format!("base64 {what}"), max_len));
    }
    let compact: String = text
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| SamlError::xml(format!("{what} is not valid base64")))
}

/// Encode base64 (standard alphabet, padded, one line).
pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Escape text content for XML.
pub(crate) fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Escape an attribute value for XML (double-quoted).
pub(crate) fn escape_attribute(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
    out
}

/// Compare two byte strings in time that depends only on their lengths.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Convert a fixed `r || s` ECDSA signature to DER.
pub(crate) fn ecdsa_fixed_to_der(fixed: &[u8], field_len: usize) -> Result<Vec<u8>, SamlError> {
    if fixed.len() != 2 * field_len {
        return Err(SamlError::SignatureInvalid);
    }
    let (r, s) = fixed.split_at(field_len);
    let mut writer = Writer::new();
    writer.sequence(|w| {
        w.integer_unsigned(r);
        w.integer_unsigned(s);
    });
    Ok(writer.into_bytes())
}

/// Convert a DER ECDSA signature to fixed `r || s` with `field_len`-byte
/// halves.
pub(crate) fn ecdsa_der_to_fixed(der: &[u8], field_len: usize) -> Result<Vec<u8>, SamlError> {
    let invalid = || SamlError::unsupported("an ECDSA signature that is not DER");
    let mut outer = Reader::new(der, Rules::Der);
    let mut sequence = outer.sequence("Ecdsa-Sig-Value").map_err(|_| invalid())?;
    let r = sequence
        .integer_bytes(Tag::INTEGER, "r")
        .map_err(|_| invalid())?;
    let s = sequence
        .integer_bytes(Tag::INTEGER, "s")
        .map_err(|_| invalid())?;
    sequence.finish("Ecdsa-Sig-Value").map_err(|_| invalid())?;
    outer.finish("Ecdsa-Sig-Value").map_err(|_| invalid())?;
    let mut out = Vec::with_capacity(2 * field_len);
    for half in [r, s] {
        let magnitude = crate::asn1::unsigned_magnitude(half).ok_or_else(invalid)?;
        if magnitude.len() > field_len {
            return Err(invalid());
        }
        out.extend(std::iter::repeat_n(0u8, field_len - magnitude.len()));
        out.extend_from_slice(magnitude);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ecdsa_forms_round_trip() {
        let mut fixed = vec![0u8; 64];
        fixed[0] = 0x80;
        fixed[31] = 1;
        fixed[63] = 2;
        let der = ecdsa_fixed_to_der(&fixed, 32).unwrap_or_default();
        assert_eq!(ecdsa_der_to_fixed(&der, 32).unwrap_or_default(), fixed);
        assert!(ecdsa_fixed_to_der(&fixed, 48).is_err());
    }

    #[test]
    fn base64_allows_wrapping_only() {
        assert_eq!(
            decode_base64("AQID\n BA==", "value", 100).unwrap_or_default(),
            vec![1, 2, 3, 4]
        );
        assert!(decode_base64("AQID*BA==", "value", 100).is_err());
        assert!(decode_base64("AQIDBA", "value", 100).is_err());
        assert!(decode_base64("AQIDBA==", "value", 4).is_err());
    }
}
