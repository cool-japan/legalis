//! RFC 7468 textual encoding ("PEM").

use super::{base64_decode, base64_encode};
use crate::error::{CryptoError, Result};

/// Largest PEM text accepted, in bytes (1 MiB).
pub const MAX_PEM_LEN: usize = 1 << 20;

const WHAT: &str = "PEM";

fn check_label(label: &str) -> Result<()> {
    // RFC 7468 §3: printable ASCII except '-', single spaces between words.
    let ok = !label.is_empty()
        && label.len() <= 64
        && label
            .bytes()
            .all(|c| (0x21..=0x7e).contains(&c) && c != b'-' || c == b' ')
        && !label.starts_with(' ')
        && !label.ends_with(' ')
        && !label.contains("  ");
    if ok {
        Ok(())
    } else {
        Err(CryptoError::malformed(WHAT, "invalid label"))
    }
}

/// Encodes `der` under `label` (for example `PUBLIC KEY`): 64-character
/// base64 lines, LF line ends, a final LF.
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::{pem_decode, pem_encode};
///
/// let pem = pem_encode("PUBLIC KEY", b"\x30\x00")?;
/// assert_eq!(pem, "-----BEGIN PUBLIC KEY-----\nMAA=\n-----END PUBLIC KEY-----\n");
/// assert_eq!(pem_decode(&pem, "PUBLIC KEY")?, b"\x30\x00");
/// assert!(pem_decode(&pem, "PRIVATE KEY").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an invalid label.
pub fn pem_encode(label: &str, der: &[u8]) -> Result<String> {
    check_label(label)?;
    let body = base64_encode(der);
    let mut out = String::with_capacity(body.len() + body.len() / 64 + 2 * label.len() + 40);
    out.push_str("-----BEGIN ");
    out.push_str(label);
    out.push_str("-----\n");
    let mut rest = body.as_str();
    while !rest.is_empty() {
        let (line, tail) = rest.split_at(rest.len().min(64));
        out.push_str(line);
        out.push('\n');
        rest = tail;
    }
    out.push_str("-----END ");
    out.push_str(label);
    out.push_str("-----\n");
    Ok(out)
}

/// Decodes a PEM document whose label must equal `label`.
///
/// # Errors
///
/// As for [`pem_decode_labelled`]; [`CryptoError::Malformed`] when the
/// label differs.
pub fn pem_decode(text: &str, label: &str) -> Result<Vec<u8>> {
    let (found, der) = pem_decode_labelled(text)?;
    if found != label {
        return Err(CryptoError::malformed(
            WHAT,
            format!("expected label {label:?}, found {found:?}"),
        ));
    }
    Ok(der)
}

/// Decodes a PEM document and returns its label and contents.
///
/// Strict (RFC 7468 §3 "strict" parsing, with LF or CRLF line ends and
/// lines of any length): exactly one block, nothing before it, only
/// whitespace after it, matching `BEGIN` / `END` labels, no RFC 1421
/// headers, canonical padded base64.
///
/// # Errors
///
/// [`CryptoError::LimitExceeded`] above [`MAX_PEM_LEN`];
/// [`CryptoError::Malformed`] for anything else that is not a single strict
/// PEM block.
pub fn pem_decode_labelled(text: &str) -> Result<(String, Vec<u8>)> {
    if text.len() > MAX_PEM_LEN {
        return Err(CryptoError::limit(format!(
            "PEM text longer than {MAX_PEM_LEN} bytes"
        )));
    }
    let mut lines = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    let first = lines
        .next()
        .ok_or_else(|| CryptoError::malformed(WHAT, "empty"))?;
    let label = first
        .strip_prefix("-----BEGIN ")
        .and_then(|l| l.strip_suffix("-----"))
        .ok_or_else(|| CryptoError::malformed(WHAT, "missing BEGIN line"))?;
    check_label(label)?;
    let end_line = format!("-----END {label}-----");
    let mut body = String::new();
    let mut ended = false;
    for line in lines.by_ref() {
        if line == end_line {
            ended = true;
            break;
        }
        if line.is_empty() {
            return Err(CryptoError::malformed(WHAT, "empty line inside the block"));
        }
        if !line
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
        {
            return Err(CryptoError::malformed(
                WHAT,
                "unexpected character or header inside the block",
            ));
        }
        body.push_str(line);
    }
    if !ended {
        return Err(CryptoError::malformed(WHAT, "missing END line"));
    }
    if lines.any(|l| !l.trim().is_empty()) {
        return Err(CryptoError::malformed(WHAT, "text after the END line"));
    }
    let der = base64_decode(&body)?;
    Ok((label.to_owned(), der))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn strict_parsing() {
        let der: Vec<u8> = (0..100u8).collect();
        let pem = pem_encode("PRIVATE KEY", &der).unwrap();
        assert_eq!(pem_decode(&pem, "PRIVATE KEY").unwrap(), der);
        let crlf = pem.replace('\n', "\r\n");
        assert_eq!(pem_decode(&crlf, "PRIVATE KEY").unwrap(), der);
        assert!(pem_decode(&format!("junk\n{pem}"), "PRIVATE KEY").is_err());
        assert!(pem_decode(&format!("{pem}junk\n"), "PRIVATE KEY").is_err());
        assert!(pem_decode(&format!("{pem}\n  \n"), "PRIVATE KEY").is_ok());
        assert!(pem_decode(&pem.replace("END PRIVATE", "END PUBLIC"), "PRIVATE KEY").is_err());
        let with_header = pem.replacen("-----\n", "-----\nProc-Type: 4,ENCRYPTED\n", 1);
        assert!(pem_decode(&with_header, "PRIVATE KEY").is_err());
        let with_gap = pem.replacen("-----\n", "-----\n\n", 1);
        assert!(pem_decode(&with_gap, "PRIVATE KEY").is_err());
        assert!(pem_encode("BAD-LABEL", &der).is_err());
        assert!(pem_encode(" X", &der).is_err());
        let big = "A".repeat(MAX_PEM_LEN + 1);
        assert!(matches!(
            pem_decode(&big, "X"),
            Err(CryptoError::LimitExceeded { .. })
        ));
    }

    proptest! {
        #[test]
        fn never_panics(raw in proptest::collection::vec(any::<u8>(), 0..200)) {
            let text = String::from_utf8_lossy(&raw);
            let _ = pem_decode_labelled(&text);
            let wrapped = format!("-----BEGIN X-----\n{text}\n-----END X-----\n");
            let _ = pem_decode_labelled(&wrapped);
        }

        #[test]
        fn round_trip(der in proptest::collection::vec(any::<u8>(), 0..300)) {
            let pem = pem_encode("CERTIFICATE", &der).unwrap();
            prop_assert_eq!(pem_decode(&pem, "CERTIFICATE").unwrap(), der);
        }
    }
}
