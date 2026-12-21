//! Preparing message content for the SMTP `DATA` phase (RFC 5321
//! §4.5.2): CRLF normalisation and dot-stuffing.

use crate::error::NetError;

/// Longest line SMTP allows, without the CRLF (RFC 5321 §4.5.3.1.6).
pub(crate) const MAX_DATA_LINE: usize = 998;

/// Convert every line ending (CRLF, lone CR, lone LF) to CRLF and make
/// sure non-empty content ends with CRLF.
///
/// # Errors
///
/// [`NetError::InvalidRequest`] when a line is longer than
/// [`MAX_DATA_LINE`] bytes, which servers are allowed to reject or
/// truncate.
pub(crate) fn normalize_crlf(data: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 32 + 2);
    let mut line_len = 0_usize;
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\r' => {
                if data.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                out.extend_from_slice(b"\r\n");
                line_len = 0;
            }
            b'\n' => {
                out.extend_from_slice(b"\r\n");
                line_len = 0;
            }
            b => {
                out.push(b);
                line_len += 1;
                if line_len > MAX_DATA_LINE {
                    return Err(NetError::invalid_request(format!(
                        "message line longer than {MAX_DATA_LINE} bytes; encode the content \
                         (quoted-printable or base64) before sending"
                    )));
                }
            }
        }
        i += 1;
    }
    if !out.is_empty() && !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    Ok(out)
}

/// Dot-stuff CRLF-normalised content (a line starting with `.` gets one
/// more) and append the `.` terminator line.
pub(crate) fn dot_stuff(normalized: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(normalized.len() + normalized.len() / 64 + 5);
    let mut at_line_start = true;
    for &b in normalized {
        if at_line_start && b == b'.' {
            out.push(b'.');
        }
        out.push(b);
        at_line_start = b == b'\n';
    }
    out.extend_from_slice(b".\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_every_line_ending() -> Result<(), NetError> {
        assert_eq!(normalize_crlf(b"a\nb\rc\r\nd")?, b"a\r\nb\r\nc\r\nd\r\n");
        assert_eq!(normalize_crlf(b"")?, b"");
        assert_eq!(normalize_crlf(b"\r\r\n")?, b"\r\n\r\n");
        Ok(())
    }

    #[test]
    fn long_lines_are_rejected() {
        assert!(normalize_crlf(&[b'x'; 999]).is_err());
        assert!(normalize_crlf(&[b'x'; 998]).is_ok());
    }

    #[test]
    fn stuffs_leading_dots_only() {
        assert_eq!(
            dot_stuff(b".a\r\nb.c\r\n..\r\n"),
            b"..a\r\nb.c\r\n...\r\n.\r\n"
        );
        assert_eq!(dot_stuff(b""), b".\r\n");
    }
}
