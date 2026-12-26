//! The statements of L4 text, some at a time.

use super::{Limits, Part, Parts, text};
use crate::InteropResult;
use crate::l4::starts_statement;
use std::io::BufRead;

pub(crate) struct L4Parts<R> {
    reader: R,
    limits: Limits,
    /// The part that is being read.
    open: Vec<u8>,
    records: usize,
    /// Lines before `open`, and in it.
    before: usize,
    lines: usize,
    peak: usize,
    done: bool,
}

impl<R: BufRead> L4Parts<R> {
    pub(super) fn new(reader: R, limits: Limits) -> Self {
        Self {
            reader,
            limits,
            open: Vec::new(),
            records: 0,
            before: 0,
            lines: 0,
            peak: 0,
            done: false,
        }
    }

    fn take(&mut self) -> InteropResult<Part> {
        let part = Part {
            text: text(std::mem::take(&mut self.open))?,
            records: std::mem::take(&mut self.records),
            lines: self.before,
        };
        self.before += std::mem::take(&mut self.lines);
        Ok(part)
    }
}

impl<R: BufRead> Parts for L4Parts<R> {
    fn next_part(&mut self) -> InteropResult<Option<Part>> {
        while !self.done {
            let mut line = Vec::new();
            if self.reader.read_until(b'\n', &mut line)? == 0 {
                self.done = true;
                return self.take().map(Some);
            }
            self.peak = self.peak.max(self.open.len() + line.len());
            let starts = starts_statement(&String::from_utf8_lossy(&line));
            let full = self.records >= self.limits.records || self.open.len() >= self.limits.bytes;
            let part = (starts && self.records > 0 && full)
                .then(|| self.take())
                .transpose()?;
            self.records += usize::from(starts);
            self.lines += 1;
            self.open.append(&mut line);
            if part.is_some() {
                return Ok(part);
            }
        }
        Ok(None)
    }

    fn peak(&self) -> usize {
        self.peak
    }
}
