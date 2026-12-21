//! The captured-output buffer behind `print`.
//!
//! The cap is enforced while a line is being built, piece by piece, and at
//! most the remaining room is ever copied out of a Lua string. A script that
//! passes the same large string to `print` many times therefore cannot make
//! the host allocate more than the output cap (plus one conversion of a
//! single non-string value), whatever the script's Lua memory limit is.

/// Text captured from `print`, bounded by the run's output cap.
#[derive(Default)]
pub(crate) struct Output {
    pub(crate) text: String,
    pub(crate) truncated: bool,
}

impl Output {
    /// Append `bytes` (lossily decoded as UTF-8, like Lua strings are when
    /// they are printed) without letting `text` grow beyond `cap` bytes.
    ///
    /// Returns `false` when the piece did not fit: the longest prefix that
    /// fits on a character boundary has been appended and `truncated` is
    /// set. Only the first `cap - text.len()` bytes of `bytes` are read.
    pub(crate) fn push_bytes(&mut self, bytes: &[u8], cap: usize) -> bool {
        let room = cap.saturating_sub(self.text.len());
        let cut = bytes.len() > room;
        let slice = bytes.get(..bytes.len().min(room)).unwrap_or_default();
        let mut chunks = slice.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            if !self.push_str(chunk.valid(), cap) {
                return false;
            }
            if !chunk.invalid().is_empty() {
                if cut && chunks.peek().is_none() {
                    // Possibly a multi-byte character split by the cap: drop
                    // it rather than invent a replacement character.
                    self.truncated = true;
                    return false;
                }
                if !self.push_str("\u{FFFD}", cap) {
                    return false;
                }
            }
        }
        if cut {
            self.truncated = true;
        }
        !cut
    }

    /// Append `piece` up to `cap` bytes in total, cutting on a character
    /// boundary. Returns `false` (and sets `truncated`) when it did not fit.
    pub(crate) fn push_str(&mut self, piece: &str, cap: usize) -> bool {
        let room = cap.saturating_sub(self.text.len());
        if piece.len() <= room {
            self.text.push_str(piece);
            return true;
        }
        let mut end = room;
        while end > 0 && !piece.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(piece.get(..end).unwrap_or_default());
        self.truncated = true;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::Output;

    #[test]
    fn fits_exactly() {
        let mut out = Output::default();
        assert!(out.push_bytes(b"abc", 4));
        assert!(out.push_str("\n", 4));
        assert_eq!(out.text, "abc\n");
        assert!(!out.truncated);
    }

    #[test]
    fn cuts_on_a_char_boundary_without_inventing_a_replacement() {
        let mut out = Output::default();
        assert!(!out.push_bytes("ああ".as_bytes(), 4));
        assert_eq!(out.text, "あ");
        assert!(out.truncated);

        let mut out = Output::default();
        assert!(!out.push_bytes("あああ".as_bytes(), 5));
        assert_eq!(out.text, "あ");
    }

    #[test]
    fn invalid_bytes_become_replacement_characters() {
        let mut out = Output::default();
        assert!(out.push_bytes(b"a\xffb", 100));
        assert_eq!(out.text, "a\u{FFFD}b");
    }

    #[test]
    fn replacement_that_does_not_fit_truncates() {
        let mut out = Output::default();
        assert!(!out.push_bytes(b"a\xff", 2));
        assert_eq!(out.text, "a");
        assert!(out.truncated);
    }

    #[test]
    fn full_buffer_rejects_everything_but_empty_pieces() {
        let mut out = Output::default();
        assert!(out.push_bytes(b"xy", 2));
        assert!(out.push_bytes(b"", 2));
        assert!(!out.push_str("\t", 2));
        assert_eq!(out.text, "xy");
    }
}
