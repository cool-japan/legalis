//! Detection of text that cannot be rasterised.
//!
//! `to_png()` parses SVG without any font, so usvg drops every `<text>`
//! element while parsing (the node never reaches the tree, so
//! `usvg::Tree::has_text_nodes` cannot report it). [`TextProbe`] is a font
//! resolver without fonts that records whether usvg asked it for one, which
//! happens exactly when the document contains text to lay out.

use std::sync::atomic::{AtomicBool, Ordering};

/// A [`usvg::FontResolver`] that has no fonts and remembers whether any
/// text asked for one.
#[derive(Debug, Default)]
pub(crate) struct TextProbe {
    requested: AtomicBool,
}

impl TextProbe {
    /// Whether usvg tried to select a font, i.e. text was present and has
    /// been left out of the parsed tree.
    pub(crate) fn text_requested(&self) -> bool {
        self.requested.load(Ordering::Relaxed)
    }
}

impl usvg::FontResolver for TextProbe {
    fn select_font(&self, _font: &usvg::Font) -> Option<usvg::FontKey> {
        self.requested.store(true, Ordering::Relaxed);
        None
    }

    fn select_fallback(
        &self,
        _c: char,
        _font: &usvg::Font,
        _used: &[usvg::FontKey],
    ) -> Option<usvg::FontKey> {
        self.requested.store(true, Ordering::Relaxed);
        None
    }

    fn load(&self, _key: usvg::FontKey) -> Option<usvg::FontData> {
        None
    }
}
