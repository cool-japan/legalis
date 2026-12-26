//! PDF files: their objects, not their pages.
//!
//! [`Pdf`] reads the objects of a file (ISO 32000-1, 7.5): cross-reference
//! tables and streams, incremental updates, object streams, and damaged
//! files by looking for the objects. [`write::Writer`] writes files and
//! incremental updates. What the objects mean is up to
//! [`crate::pdf_legal`].

pub(crate) mod object;
mod read;
pub(crate) mod text;
pub(crate) mod write;

pub(crate) use object::{Dictionary, Object, Reference};
pub(crate) use read::Pdf;

use crate::InteropError;

/// The beginning of every PDF file.
pub(crate) const HEADER: &str = "%PDF-";

fn malformed(message: impl std::fmt::Display) -> InteropError {
    InteropError::ParseError(format!("PDF: {message}"))
}

#[cfg(test)]
mod tests;
