//! SMTP replies (RFC 5321 §4.2): three-digit codes, multi-line replies and
//! RFC 3463 enhanced status codes.

use std::fmt;

use tokio::io::AsyncBufRead;

use crate::error::NetError;
use crate::redact::REDACTED;
use crate::stream::{read_line, transport};

/// Longest reply line accepted (RFC 5321 allows 512 octets; servers often
/// exceed it, so the limit is generous but finite).
pub(crate) const MAX_REPLY_LINE: usize = 4096;
/// Most lines accepted in one multi-line reply.
pub(crate) const MAX_REPLY_LINES: usize = 256;
/// Characters of reply text shown by `Display`.
const DISPLAY_LIMIT: usize = 512;

/// An RFC 3463 enhanced status code such as `5.7.8`.
///
/// ```
/// use legalis_net::smtp::EnhancedCode;
///
/// let code: EnhancedCode = "5.1.1".parse()?;
/// assert_eq!((code.class(), code.subject(), code.detail()), (5, 1, 1));
/// assert_eq!(code.to_string(), "5.1.1");
/// assert!("6.0.0".parse::<EnhancedCode>().is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EnhancedCode {
    class: u8,
    subject: u16,
    detail: u16,
}

impl EnhancedCode {
    /// The class: 2 (success), 4 (persistent transient failure) or 5
    /// (permanent failure).
    pub fn class(&self) -> u8 {
        self.class
    }

    /// The subject (for example 1 = addressing, 7 = security).
    pub fn subject(&self) -> u16 {
        self.subject
    }

    /// The detail within the subject.
    pub fn detail(&self) -> u16 {
        self.detail
    }
}

impl fmt::Display for EnhancedCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.class, self.subject, self.detail)
    }
}

fn parse_number(part: &str, max_digits: usize) -> Option<u16> {
    if part.is_empty() || part.len() > max_digits || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

impl std::str::FromStr for EnhancedCode {
    type Err = NetError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || NetError::protocol(format!("invalid enhanced status code {s:?}"));
        let mut parts = s.split('.');
        let (Some(class), Some(subject), Some(detail), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid());
        };
        let class = match class {
            "2" => 2,
            "4" => 4,
            "5" => 5,
            _ => return Err(invalid()),
        };
        Ok(Self {
            class,
            subject: parse_number(subject, 3).ok_or_else(invalid)?,
            detail: parse_number(detail, 3).ok_or_else(invalid)?,
        })
    }
}

/// A complete (possibly multi-line) SMTP reply.
///
/// ```
/// use legalis_net::smtp::Reply;
///
/// let reply = Reply::parse_lines(&["250-mail.example greets you", "250 SIZE 1000"])?;
/// assert_eq!(reply.code(), 250);
/// assert_eq!(reply.lines(), ["mail.example greets you", "SIZE 1000"]);
/// assert!(reply.is_positive_completion());
///
/// let rejected = Reply::parse_lines(&["550 5.1.1 no such user"])?;
/// assert!(rejected.is_permanent());
/// assert_eq!(rejected.enhanced_code().map(|c| c.to_string()), Some("5.1.1".into()));
/// assert_eq!(rejected.text(), "no such user");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    code: u16,
    enhanced: Option<EnhancedCode>,
    lines: Vec<String>,
}

impl Reply {
    /// The three-digit reply code.
    pub fn code(&self) -> u16 {
        self.code
    }

    /// The enhanced status code of the first line, if the server sent one.
    pub fn enhanced_code(&self) -> Option<EnhancedCode> {
        self.enhanced
    }

    /// The text of each line, without the code, separator and enhanced
    /// status code.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// The text of all lines joined by a space.
    pub fn text(&self) -> String {
        self.lines.join(" ")
    }

    /// `2xx`: the command succeeded.
    pub fn is_positive_completion(&self) -> bool {
        (200..300).contains(&self.code)
    }

    /// `3xx`: the server waits for more input (`354` after `DATA`, `334`
    /// during `AUTH`).
    pub fn is_intermediate(&self) -> bool {
        (300..400).contains(&self.code)
    }

    /// `4xx`: a transient failure; the same command may succeed later.
    pub fn is_transient(&self) -> bool {
        (400..500).contains(&self.code)
    }

    /// `5xx`: a permanent failure.
    pub fn is_permanent(&self) -> bool {
        (500..600).contains(&self.code)
    }

    /// Parse reply lines as received (each `ddd-text` except the last,
    /// which is `ddd text` or `ddd`).
    ///
    /// # Errors
    ///
    /// [`NetError::Protocol`] for malformed lines, codes that differ between
    /// lines, a continuation marker on the last line or a missing one
    /// before it.
    pub fn parse_lines<S: AsRef<str>>(lines: &[S]) -> Result<Self, NetError> {
        let mut parser = ReplyParser::default();
        let mut done = None;
        for (index, line) in lines.iter().enumerate() {
            if done.is_some() {
                return Err(NetError::protocol("reply continues after its final line"));
            }
            let finished = parser.push(line.as_ref().as_bytes())?;
            if finished {
                done = Some(index);
            }
        }
        if done.is_none() {
            return Err(NetError::protocol("reply has no final line"));
        }
        parser.finish()
    }

    /// The same reply with every occurrence of each of `secrets` replaced by
    /// [`REDACTED`], so a server echoing a credential cannot leak it into an
    /// error message.
    pub(crate) fn scrubbed(mut self, secrets: &[String]) -> Self {
        for line in &mut self.lines {
            for secret in secrets.iter().filter(|s| !s.is_empty()) {
                if line.contains(secret.as_str()) {
                    *line = line.replace(secret.as_str(), REDACTED);
                }
            }
        }
        self
    }
}

impl fmt::Display for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some(enhanced) = self.enhanced {
            write!(f, " {enhanced}")?;
        }
        let text = self.text();
        if !text.is_empty() {
            let shown: String = text.chars().take(DISPLAY_LIMIT).collect();
            write!(f, " {shown}")?;
            if shown.len() < text.len() {
                f.write_str("...")?;
            }
        }
        Ok(())
    }
}

/// Accumulates reply lines.
#[derive(Debug, Default)]
pub(crate) struct ReplyParser {
    code: Option<u16>,
    enhanced: Option<EnhancedCode>,
    lines: Vec<String>,
}

impl ReplyParser {
    /// Add one received line; `Ok(true)` when it was the final line.
    pub(crate) fn push(&mut self, raw: &[u8]) -> Result<bool, NetError> {
        if self.lines.len() >= MAX_REPLY_LINES {
            return Err(NetError::protocol(format!(
                "reply has more than {MAX_REPLY_LINES} lines"
            )));
        }
        let shown = || {
            let text = String::from_utf8_lossy(raw);
            let short: String = text.chars().take(80).collect();
            short
        };
        if raw.len() < 3 || !raw[..3].iter().all(u8::is_ascii_digit) {
            return Err(NetError::protocol(format!(
                "malformed SMTP reply line {:?}: no three-digit code",
                shown()
            )));
        }
        if !(b'2'..=b'5').contains(&raw[0]) || !(b'0'..=b'5').contains(&raw[1]) {
            return Err(NetError::protocol(format!(
                "malformed SMTP reply line {:?}: invalid reply code",
                shown()
            )));
        }
        let code = u16::from(raw[0] - b'0') * 100
            + u16::from(raw[1] - b'0') * 10
            + u16::from(raw[2] - b'0');
        if let Some(previous) = self.code
            && previous != code
        {
            return Err(NetError::protocol(format!(
                "multi-line SMTP reply changes its code from {previous} to {code}"
            )));
        }
        self.code = Some(code);
        let (last, rest) = match raw.get(3) {
            None => (true, &raw[3..3]),
            Some(b' ') => (true, &raw[4..]),
            Some(b'-') => (false, &raw[4..]),
            Some(_) => {
                return Err(NetError::protocol(format!(
                    "malformed SMTP reply line {:?}: bad separator after the code",
                    shown()
                )));
            }
        };
        let text = String::from_utf8_lossy(rest).into_owned();
        let text = self.strip_enhanced(code, text);
        self.lines.push(text);
        Ok(last)
    }

    fn strip_enhanced(&mut self, code: u16, text: String) -> String {
        let (candidate, remainder) = match text.split_once(' ') {
            Some((head, tail)) => (head, tail),
            None => (text.as_str(), ""),
        };
        match candidate.parse::<EnhancedCode>() {
            Ok(enhanced) if u16::from(enhanced.class) == code / 100 => {
                if self.enhanced.is_none() {
                    self.enhanced = Some(enhanced);
                }
                remainder.to_string()
            }
            _ => text,
        }
    }

    pub(crate) fn finish(self) -> Result<Reply, NetError> {
        let code = self
            .code
            .ok_or_else(|| NetError::protocol("empty SMTP reply"))?;
        Ok(Reply {
            code,
            enhanced: self.enhanced,
            lines: self.lines,
        })
    }
}

/// Read one complete reply from `reader`.
pub(crate) async fn read_reply<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    target: &str,
) -> Result<Reply, NetError> {
    let mut parser = ReplyParser::default();
    loop {
        let line = read_line(reader, MAX_REPLY_LINE)
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::InvalidData => NetError::protocol(format!(
                    "SMTP reply line longer than {MAX_REPLY_LINE} bytes"
                )),
                _ => transport(target, crate::error::TransportKind::Io, e),
            })?
            .ok_or_else(|| {
                transport(
                    target,
                    crate::error::TransportKind::Io,
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the SMTP server closed the connection",
                    ),
                )
            })?;
        if parser.push(&line)? {
            return parser.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_and_multi_line_replies() -> Result<(), NetError> {
        let reply = Reply::parse_lines(&["220"])?;
        assert_eq!(reply.code(), 220);
        assert_eq!(reply.lines(), [""]);
        let reply = Reply::parse_lines(&["250-first", "250-second", "250 third"])?;
        assert_eq!(reply.lines().len(), 3);
        assert_eq!(reply.text(), "first second third");
        Ok(())
    }

    #[test]
    fn malformed_replies_are_rejected() {
        for bad in [
            &["hello"][..],
            &["25"],
            &["250x text"],
            &["650 nope"],
            &["290 nope"],
            &["250-a", "251 b"],
            &["250-a"],
            &["250 a", "250 b"],
        ] {
            assert!(Reply::parse_lines(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn enhanced_codes_must_match_the_reply_class() -> Result<(), NetError> {
        let reply = Reply::parse_lines(&["250 5.1.1 odd"])?;
        assert_eq!(reply.enhanced_code(), None);
        assert_eq!(reply.text(), "5.1.1 odd");
        let reply = Reply::parse_lines(&["451-4.3.0 try", "451 4.3.0 later"])?;
        assert_eq!(
            reply.enhanced_code().map(|c| c.to_string()),
            Some("4.3.0".into())
        );
        assert_eq!(reply.text(), "try later");
        Ok(())
    }

    #[test]
    fn scrubbing_removes_secrets() -> Result<(), NetError> {
        let reply = Reply::parse_lines(&["535 5.7.8 bad token c2VjcmV0"])?
            .scrubbed(&["c2VjcmV0".to_string()]);
        assert!(!reply.to_string().contains("c2VjcmV0"));
        assert!(reply.to_string().contains(REDACTED));
        Ok(())
    }

    #[test]
    fn display_is_bounded() -> Result<(), NetError> {
        let long = format!("554 {}", "x".repeat(2000));
        let shown = Reply::parse_lines(&[long])?.to_string();
        assert!(shown.len() < 600);
        assert!(shown.ends_with("..."));
        Ok(())
    }

    #[tokio::test]
    async fn reading_stops_at_the_final_line_and_bounds_lines() {
        let mut input: &[u8] = b"250-a\r\n250 b\r\n220 next\r\n";
        let reply = read_reply(&mut input, "smtp://t").await;
        assert!(reply.is_ok_and(|r| r.lines() == ["a", "b"]));
        let many = "250-x\r\n".repeat(MAX_REPLY_LINES + 1);
        let mut input = many.as_bytes();
        assert!(matches!(
            read_reply(&mut input, "smtp://t").await,
            Err(NetError::Protocol { .. })
        ));
        let mut closed: &[u8] = b"250-a\r\n";
        assert!(matches!(
            read_reply(&mut closed, "smtp://t").await,
            Err(NetError::Transport { .. })
        ));
    }
}
