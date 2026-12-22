//! Strict, bounded PEM (RFC 7468) decoding and encoding.
//!
//! Text outside `-----BEGIN` / `-----END` blocks is ignored, as RFC 7468
//! section 5.2 allows; inside a block only base64 lines (standard
//! alphabet, padding at the end only) and whitespace are accepted. A block
//! without its end line, mismatched labels and invalid base64 are errors,
//! never silently skipped.

use base64::Engine as _;

use super::error::X509Error;

/// Largest PEM text accepted.
pub(crate) const MAX_PEM_INPUT: usize = 16 * 1024 * 1024;
/// Most blocks accepted in one PEM text.
pub(crate) const MAX_PEM_BLOCKS: usize = 1024;

/// One decoded block: its label and contents.
pub(crate) struct PemBlock {
    pub(crate) label: String,
    pub(crate) der: Vec<u8>,
}

/// Decode every block of `input`.
pub(crate) fn parse_blocks(input: &[u8]) -> Result<Vec<PemBlock>, X509Error> {
    if input.len() > MAX_PEM_INPUT {
        return Err(X509Error::TooLarge {
            what: "PEM input",
            limit: MAX_PEM_INPUT,
        });
    }
    let text = std::str::from_utf8(input)
        .map_err(|_| X509Error::malformed("PEM", "the input is not UTF-8 text"))?;
    let mut blocks = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r').trim();
        match &mut current {
            None => {
                if let Some(label) = line
                    .strip_prefix("-----BEGIN ")
                    .and_then(|l| l.strip_suffix("-----"))
                {
                    if !label
                        .bytes()
                        .all(|b| b.is_ascii_graphic() && b != b'-' || b == b' ')
                    {
                        return Err(X509Error::malformed("PEM", "invalid label"));
                    }
                    current = Some((label.to_string(), String::new()));
                } else if line.starts_with("-----END ") {
                    return Err(X509Error::malformed("PEM", "END line without BEGIN"));
                }
            }
            Some((label, body)) => {
                if let Some(end) = line
                    .strip_prefix("-----END ")
                    .and_then(|l| l.strip_suffix("-----"))
                {
                    if end != label {
                        return Err(X509Error::malformed("PEM", "BEGIN and END labels differ"));
                    }
                    let der = base64::engine::general_purpose::STANDARD
                        .decode(body.as_bytes())
                        .map_err(|_| X509Error::malformed("PEM", "invalid base64"))?;
                    if blocks.len() >= MAX_PEM_BLOCKS {
                        return Err(X509Error::TooLarge {
                            what: "PEM blocks",
                            limit: MAX_PEM_BLOCKS,
                        });
                    }
                    blocks.push(PemBlock {
                        label: std::mem::take(label),
                        der,
                    });
                    current = None;
                } else if line.starts_with("-----") {
                    return Err(X509Error::malformed("PEM", "unexpected boundary line"));
                } else if line.contains(':') {
                    return Err(X509Error::malformed(
                        "PEM",
                        "encapsulated headers (RFC 1421) are not supported",
                    ));
                } else {
                    body.extend(line.chars().filter(|c| !c.is_whitespace()));
                }
            }
        }
    }
    if current.is_some() {
        return Err(X509Error::malformed("PEM", "BEGIN line without END"));
    }
    Ok(blocks)
}

/// The contents of every block labelled `label`; other blocks are ignored.
pub(crate) fn parse_label(input: &[u8], label: &str) -> Result<Vec<Vec<u8>>, X509Error> {
    Ok(parse_blocks(input)?
        .into_iter()
        .filter(|b| b.label == label)
        .map(|b| b.der)
        .collect())
}

/// Encode `der` as one PEM block (64-character lines).
pub(crate) fn encode(label: &str, der: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in body.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_errors() -> Result<(), X509Error> {
        let pem = encode("CERTIFICATE", &[1, 2, 3, 4, 5]);
        let text = format!("explanatory text\n{pem}\r\n{}", encode("X509 CRL", &[9]));
        let blocks = parse_blocks(text.as_bytes())?;
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            parse_label(text.as_bytes(), "CERTIFICATE")?,
            vec![vec![1, 2, 3, 4, 5]]
        );
        for bad in [
            "-----BEGIN CERTIFICATE-----\nAQID\n",
            "-----BEGIN CERTIFICATE-----\nAQID\n-----END X509 CRL-----\n",
            "-----BEGIN CERTIFICATE-----\nA=QID\n-----END CERTIFICATE-----\n",
            "-----END CERTIFICATE-----\n",
            "-----BEGIN CERTIFICATE-----\nProc-Type: 4,ENCRYPTED\n-----END CERTIFICATE-----\n",
        ] {
            assert!(parse_blocks(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(parse_blocks(&[0xff, 0xfe]).is_err());
        Ok(())
    }
}
