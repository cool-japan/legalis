//! Text that crosses from a statute (or a configuration) into generated
//! source: identifiers, comments and string literals.
//!
//! Nothing of a statute reaches a generated file except through this module,
//! so a title, an id or an attribute name can never end a comment, close a
//! string or add a declaration, whatever it contains.
//!
//! Identifiers are ASCII. An id made of ASCII letters, digits, `-`, `_` and
//! white space keeps the name it always had (`adult-rights` is `AdultRights`
//! and `adult_rights`). Any other character is dropped, and since two ids can
//! then look alike, a digest of the original id is appended. Leading digits
//! and reserved words get a prefix or suffix.

use std::collections::BTreeMap;

use super::evm::keccak;
use super::functions::ChainResult;
use super::types_19::{ChainError, TargetPlatform};

/// The longest identifier taken from an id before it is shortened to a
/// prefix and a digest. (Move and TEAL limit identifiers to 255 bytes,
/// file systems do too, and suffixes such as `RecursiveVerifier` follow.)
const MAX_IDENTIFIER: usize = 96;

/// Words that some target reserves, or that a generated file declares
/// itself, in the PascalCase position (contract, struct, circuit names).
const RESERVED_TYPES: &[&str] = &[
    "AccountId",
    "AccountInfo",
    "Accounts",
    "Addr",
    "Address",
    "Binary",
    "Bool",
    "Box",
    "ByteArray",
    "CheckEligibility",
    "Clock",
    "Context",
    "Contract",
    "ContractAddress",
    "ContractState",
    "Default",
    "Deps",
    "DepsMut",
    "DiamondStorage",
    "EffectApplied",
    "EligibilityChecked",
    "Env",
    "Err",
    "Event",
    "ExecuteMsg",
    "False",
    "Field",
    "Identity",
    "Initialize",
    "InstantiateMsg",
    "MessageInfo",
    "None",
    "Ok",
    "Option",
    "Program",
    "Pubkey",
    "QueryMsg",
    "Response",
    "Result",
    "Self",
    "Signer",
    "Some",
    "State",
    "Statute",
    "StatuteAccount",
    "StatuteChecker",
    "StatuteContract",
    "StdResult",
    "Storage",
    "String",
    "System",
    "True",
    "U256",
    "Vec",
];

/// Words that some target reserves in the snake_case position (module,
/// contract, program and function names): the keywords of Rust, Move, Cairo,
/// Sway, Solidity, Vyper, Noir, Leo and FunC, and names the templates use.
const RESERVED_MODULES: &[&str] = &[
    "abi",
    "abort",
    "abstract",
    "account",
    "acquires",
    "address",
    "aleo",
    "alloc",
    "and",
    "anonymous",
    "as",
    "asm",
    "assembly",
    "assert",
    "async",
    "at",
    "auto",
    "await",
    "become",
    "block",
    "bool",
    "box",
    "break",
    "byte",
    "bytes",
    "case",
    "catch",
    "class",
    "component",
    "const",
    "constant",
    "constructor",
    "continue",
    "contract",
    "copy",
    "copyof",
    "core",
    "crate",
    "days",
    "def",
    "default",
    "define",
    "delete",
    "dep",
    "do",
    "dyn",
    "elif",
    "else",
    "emit",
    "enum",
    "ether",
    "event",
    "except",
    "exists",
    "export",
    "extern",
    "external",
    "fallback",
    "false",
    "field",
    "final",
    "finally",
    "fixed",
    "fn",
    "for",
    "friend",
    "from",
    "fun",
    "function",
    "gen",
    "global",
    "group",
    "has",
    "hours",
    "if",
    "immutable",
    "impl",
    "implements",
    "import",
    "in",
    "include",
    "indexed",
    "inline",
    "input",
    "int",
    "interface",
    "internal",
    "ink",
    "invariant",
    "is",
    "key",
    "let",
    "library",
    "log",
    "loop",
    "macro",
    "main",
    "map",
    "mapping",
    "match",
    "memory",
    "minutes",
    "mod",
    "modifier",
    "module",
    "move",
    "msg",
    "mut",
    "mutable",
    "native",
    "new",
    "none",
    "not",
    "null",
    "of",
    "or",
    "output",
    "override",
    "owner",
    "package",
    "partial",
    "pass",
    "payable",
    "phantom",
    "pragma",
    "predicate",
    "priv",
    "private",
    "proc",
    "program",
    "promise",
    "pub",
    "public",
    "pure",
    "raise",
    "receive",
    "record",
    "ref",
    "reference",
    "relocatable",
    "return",
    "returns",
    "scalar",
    "script",
    "sealed",
    "seconds",
    "self",
    "sender",
    "signal",
    "signature",
    "signer",
    "size_of",
    "sizeof",
    "spec",
    "static",
    "std",
    "storage",
    "store",
    "string",
    "struct",
    "super",
    "supports",
    "switch",
    "template",
    "test",
    "then",
    "this",
    "throw",
    "trait",
    "transition",
    "true",
    "try",
    "tx",
    "type",
    "typedef",
    "typeof",
    "u128",
    "u16",
    "u256",
    "u32",
    "u64",
    "u8",
    "unchecked",
    "unicode",
    "union",
    "unsafe",
    "unsized",
    "until",
    "use",
    "using",
    "var",
    "vector",
    "view",
    "virtual",
    "weeks",
    "wei",
    "where",
    "while",
    "with",
    "years",
    "yield",
];

/// Eight hexadecimal digits that identify `text`.
pub(crate) fn short_digest(text: &str) -> String {
    let digest = keccak(text.as_bytes());
    digest[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether dropping the characters no identifier can hold loses nothing that
/// distinguishes ids. Separators are folded as they always were.
fn is_plain(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || c.is_whitespace())
        && text.chars().any(|c| c.is_ascii_alphanumeric())
        && text.len() <= MAX_IDENTIFIER
}

/// `text` as a PascalCase identifier (see the [module documentation](self)).
pub(crate) fn pascal_identifier(text: &str) -> String {
    let mut out = String::new();
    for part in text.split(|c: char| matches!(c, '-' | '_') || c.is_whitespace()) {
        let mut letters = part.chars().filter(char::is_ascii_alphanumeric);
        if let Some(first) = letters.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(letters);
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert_str(0, "Statute");
    }
    out.truncate(MAX_IDENTIFIER);
    if !is_plain(text) {
        out.push_str(&short_digest(text));
    } else if RESERVED_TYPES.contains(&out.as_str()) {
        out.push_str("Statute");
    }
    out
}

/// `text` as a snake_case identifier (see the [module documentation](self)).
pub(crate) fn snake_identifier(text: &str) -> String {
    let mut out: String = text
        .chars()
        .filter_map(|c| match c {
            c if c.is_ascii_alphanumeric() => Some(c.to_ascii_lowercase()),
            '-' | '_' => Some('_'),
            c if c.is_whitespace() => Some('_'),
            _ => None,
        })
        .collect();
    if !out.starts_with(|c: char| c.is_ascii_lowercase()) {
        out.insert_str(0, "statute_");
    }
    out.truncate(MAX_IDENTIFIER);
    if !is_plain(text) {
        out.push('_');
        out.push_str(&short_digest(text));
    } else if RESERVED_MODULES.contains(&out.as_str()) {
        out.push_str("_statute");
    }
    out
}

/// The name a contract for `platform` gets from a statute id: the one
/// function that derives it, for every target.
///
/// ```
/// use legalis_chain::{contract_identifier, TargetPlatform};
///
/// assert_eq!(contract_identifier(TargetPlatform::Solidity, "adult-rights"), "AdultRights");
/// assert_eq!(contract_identifier(TargetPlatform::Move, "adult-rights"), "adult_rights");
/// assert_eq!(contract_identifier(TargetPlatform::Move, "module"), "module_statute");
/// assert_eq!(contract_identifier(TargetPlatform::Solidity, "42 USC"), "Statute42USC");
/// ```
#[must_use]
pub fn contract_identifier(platform: TargetPlatform, statute_id: &str) -> String {
    match platform {
        TargetPlatform::Solidity
        | TargetPlatform::ZkSyncEra
        | TargetPlatform::Base
        | TargetPlatform::PolygonZkEvm
        | TargetPlatform::Scroll
        | TargetPlatform::Linea
        | TargetPlatform::AvalancheSubnet
        | TargetPlatform::ArbitrumStylus
        | TargetPlatform::Solana
        | TargetPlatform::Near
        | TargetPlatform::Sway
        | TargetPlatform::Circom => pascal_identifier(statute_id),
        TargetPlatform::RustWasm
        | TargetPlatform::Ink
        | TargetPlatform::PolkadotAssetHub
        | TargetPlatform::Vyper
        | TargetPlatform::Move
        | TargetPlatform::Cairo
        | TargetPlatform::CosmWasm
        | TargetPlatform::Ton
        | TargetPlatform::Teal
        | TargetPlatform::Clarity
        | TargetPlatform::Noir
        | TargetPlatform::Leo => snake_identifier(statute_id),
    }
}

/// Refuses a set of statute ids of which two get the same contract name:
/// deployed side by side, one contract would replace the other.
///
/// The same id twice is a collision too.
///
/// # Errors
///
/// [`ChainError::GenerationError`] naming both ids.
pub fn check_distinct_identifiers<'a>(
    platform: TargetPlatform,
    statute_ids: impl IntoIterator<Item = &'a str>,
) -> ChainResult<()> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for id in statute_ids {
        let name = contract_identifier(platform, id);
        if let Some(other) = seen.insert(name.to_ascii_lowercase(), id) {
            return Err(ChainError::GenerationError(format!(
                "statutes '{}' and '{}' both become the contract name {name}",
                comment(other),
                comment(id)
            )));
        }
    }
    Ok(())
}

/// A name supplied by the caller (a contract name, a base contract) that is
/// written into the source as it is.
///
/// # Errors
///
/// [`ChainError::GenerationError`] unless it is an ASCII identifier that is
/// not a reserved word.
pub(crate) fn checked_name(what: &str, name: &str) -> ChainResult<()> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 128
        && !RESERVED_MODULES.contains(&name);
    if valid {
        Ok(())
    } else {
        Err(ChainError::GenerationError(format!(
            "{what} '{}' is not an identifier (ASCII letters, digits and '_', not starting with \
             a digit, not a reserved word)",
            comment(name)
        )))
    }
}

/// An import path below a package, e.g. `access/Ownable`.
///
/// # Errors
///
/// As [`checked_name`], for any segment.
pub(crate) fn checked_path(what: &str, path: &str) -> ChainResult<()> {
    path.split('/')
        .try_for_each(|segment| checked_name(what, segment))
}

/// An address literal for Solidity: `0x` and 40 hexadecimal digits, with the
/// EIP-55 checksum that the compiler insists on.
///
/// # Errors
///
/// [`ChainError::GenerationError`] when it is anything else, or carries a
/// wrong mixed-case checksum (a typing error in an address is not repaired).
pub(crate) fn checked_address(what: &str, address: &str) -> ChainResult<String> {
    let refuse =
        |why: &str| ChainError::GenerationError(format!("{what} '{}' {why}", comment(address)));
    let digits = address
        .strip_prefix("0x")
        .filter(|d| d.len() == 40 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| refuse("is not an address (0x and 40 hexadecimal digits)"))?;
    let lower = digits.to_ascii_lowercase();
    let hash = keccak(lower.as_bytes());
    let checksummed: String = lower
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let byte = hash.get(i / 2).copied().unwrap_or(0);
            let nibble = if i % 2 == 0 { byte >> 4 } else { byte & 0x0f };
            if nibble >= 8 {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect();
    let one_case = digits == lower || digits == digits.to_ascii_uppercase();
    if !one_case && digits != checksummed {
        return Err(refuse("has a wrong EIP-55 checksum"));
    }
    Ok(format!("0x{checksummed}"))
}

/// Characters that change how the text around them is displayed (Unicode
/// bidirectional controls, "Trojan Source"); solc refuses them in comments.
fn is_direction_control(c: char) -> bool {
    matches!(c,
        '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Text for any comment of any target, on one line: no control characters or
/// line separators, no bidirectional controls, and none of the delimiters
/// that could end a block comment or a documentation string or start a
/// NatSpec tag.
pub(crate) fn comment(text: &str) -> String {
    let one_line = legalis_core::text::comment_text(text);
    let mut out = String::with_capacity(one_line.len());
    let mut previous = '\0';
    for c in one_line.chars() {
        let c = match c {
            c if is_direction_control(c) => ' ',
            // A preprocessor may read `\\` at the end of a line as "the
            // comment goes on"; keep it inert.
            '\\' => '/',
            c => c,
        };
        match (previous, c) {
            // `*/`, `/*`, `-}` / `{-`, `"""` and `'''` cannot form.
            ('*', '/') | ('/', '*') | ('-', '}') | ('{', '-') | ('"', '"') | ('\'', '\'') => {
                out.push(' ');
                out.push(c);
            }
            // NatSpec reads `@tag` at the start of a word.
            (_, '@') => out.push_str("(at)"),
            _ => out.push(c),
        }
        previous = out.chars().next_back().unwrap_or('\0');
    }
    out.trim().to_string()
}

/// The body of a double-quoted string literal whose language knows `\xNN`
/// for bytes (Solidity, Vyper, Cairo and FunC for ASCII, TEAL): printable
/// ASCII except `"` and `\` as is, everything else as the escaped bytes of
/// its UTF-8 encoding.
pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if (0x20..0x7f).contains(&byte) && byte != b'"' && byte != b'\\' {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("\\x{byte:02x}"));
        }
    }
    out
}

/// The body of a single-quoted string literal of JavaScript.
pub(crate) fn js_quoted(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, ' '..='~') && !matches!(c, '\'' | '"' | '\\' | '`') {
                c.to_string()
            } else {
                format!("\\u{{{:x}}}", u32::from(c))
            }
        })
        .collect()
}

/// A key of a JavaScript object: as is when it is an identifier.
pub(crate) fn js_key(text: &str) -> String {
    if checked_name("key", text).is_ok() {
        text.to_string()
    } else {
        format!("'{}'", js_quoted(text))
    }
}

/// The body of a Rust string literal.
pub(crate) fn rust_quoted(text: &str) -> String {
    text.escape_default().to_string()
}

#[cfg(test)]
mod tests;
