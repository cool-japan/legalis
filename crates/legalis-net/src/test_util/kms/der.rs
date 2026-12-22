//! Minimal DER for the mocks' public keys.

fn push_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len < 0x100 {
        out.extend_from_slice(&[0x81, len as u8]);
    } else {
        out.extend_from_slice(&[0x82, (len >> 8) as u8, (len & 0xff) as u8]);
    }
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    push_len(&mut out, content.len());
    out.extend_from_slice(content);
    out
}

/// `SubjectPublicKeyInfo` of an ML-DSA key: algorithm
/// `2.16.840.1.101.3.4.3.<oid_last>` without parameters (RFC 9881).
pub(crate) fn ml_dsa_spki(oid_last: u8, public_key: &[u8]) -> Vec<u8> {
    let oid = tlv(
        0x06,
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, oid_last],
    );
    let algorithm = tlv(0x30, &oid);
    let mut bits = vec![0_u8];
    bits.extend_from_slice(public_key);
    let mut body = algorithm;
    body.extend_from_slice(&tlv(0x03, &bits));
    tlv(0x30, &body)
}
