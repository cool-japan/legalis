//! Names of the emitted file: ASCII, injective, never a keyword.
//!
//! A statute identifier such as `minpo-709` or `民法709条` becomes the
//! namespace `s_` followed by its *mangled* form: ASCII letters and digits
//! stay, `_` becomes `__`, and every other character becomes `_u` + its
//! code point in lower-case hexadecimal + `_`. Distinct identifiers give
//! distinct names, and [`unmangle`] gives the identifier back.
//!
//! ```
//! use legalis_core::formal::lean::{mangle, unmangle};
//!
//! assert_eq!(mangle("minpo-709"), "minpo_u2d_709");
//! assert_eq!(mangle("a_b"), "a__b");
//! assert_eq!(unmangle(&mangle("民法709条")).as_deref(), Some("民法709条"));
//! ```

use std::fmt::Write as _;

/// The injective ASCII form of `text` (see the module documentation).
#[must_use]
pub fn mangle(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if c == '_' {
            out.push_str("__");
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "_u{:x}_", u32::from(c));
        }
    }
    out
}

/// The text [`mangle`] made `name` from, or `None` when `name` is not the
/// output of [`mangle`].
#[must_use]
pub fn unmangle(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            continue;
        }
        if c != '_' {
            return None;
        }
        match chars.next()? {
            '_' => out.push('_'),
            'u' => {
                let mut digits = String::new();
                loop {
                    let d = chars.next()?;
                    if d == '_' {
                        break;
                    }
                    if digits.len() >= 8 {
                        return None;
                    }
                    digits.push(d);
                }
                let code = u32::from_str_radix(&digits, 16).ok()?;
                let decoded = char::from_u32(code)?;
                // Only characters `mangle` escapes may appear escaped, in
                // exactly the spelling it uses (lower case, no leading
                // zero), so the inverse is unique.
                if mangle(&decoded.to_string()) != format!("_u{digits}_") {
                    return None;
                }
                out.push(decoded);
            }
            _ => return None,
        }
    }
    Some(out)
}

/// A readable ASCII hint for a fact name: letters and digits kept, every
/// run of other characters one `_`, at most 32 characters. Not injective on
/// its own; binder names put the index of the fact in front.
pub(crate) fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if out.len() >= 32 {
            break;
        }
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

/// Text for a Lean comment: control characters and line separators become
/// spaces (so a line comment cannot end early), and a space is put between
/// every `/` and `-` that touch, so neither `/-` nor `-/` occurs and a block
/// comment can neither open a nested one nor end early.
pub(crate) fn comment(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous: Option<char> = None;
    for c in crate::text::comment_text(text).chars() {
        let c = if c == '\u{feff}' { ' ' } else { c };
        if matches!((previous, c), (Some('/'), '-') | (Some('-'), '/')) {
            out.push(' ');
        }
        out.push(c);
        previous = Some(c);
    }
    out
}
