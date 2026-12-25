//! Names in generated code: case conversion, the checked package name and
//! base URL, and parameter names that cannot collide with keywords or the
//! generated code's own locals.

use super::SdkLanguage;

/// Longest package name accepted.
pub const MAX_PACKAGE_NAME_LEN: usize = 100;
/// Longest API base URL accepted.
pub const MAX_BASE_URL_LEN: usize = 2048;

/// Splits an identifier into lower-case words at `_`, `-`, `.` and at
/// lower-to-upper case changes (`getStatuteVersions` -> get, statute,
/// versions).
fn words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in s.chars() {
        if c == '_' || c == '-' || c == '.' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && previous_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        current.push(c.to_ascii_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// `get_statute_versions`.
pub(super) fn snake(s: &str) -> String {
    words(s).join("_")
}

/// `GetStatuteVersions`.
pub(super) fn pascal(s: &str) -> String {
    words(s)
        .iter()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// `getStatuteVersions`.
pub(super) fn camel(s: &str) -> String {
    let pascal = pascal(s);
    let mut chars = pascal.chars();
    match chars.next() {
        Some(first) => first.to_ascii_lowercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// The package name: an ASCII letter, then letters, digits and single
/// `_`, `-` or `.` separators.
///
/// # Errors
///
/// A description of what is wrong.
pub(super) fn check_package_name(name: &str) -> Result<(), String> {
    let valid = name.len() <= MAX_PACKAGE_NAME_LEN
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
        && !name.ends_with(['_', '-', '.'])
        && !name.contains("..")
        && !name.contains("--");
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid package name {:?}: use an ASCII letter followed by letters, digits and single '_', '-' or '.' (at most {MAX_PACKAGE_NAME_LEN} characters)",
            name.chars().take(MAX_PACKAGE_NAME_LEN).collect::<String>()
        ))
    }
}

/// The base URL without a trailing `/`: `http` or `https`, a host of
/// letters, digits, `.`, `-` (or a bracketed IPv6 address), an optional
/// port and an optional path of unreserved characters. No query, fragment,
/// credentials, quotes, backslashes or white space, so the URL is a safe
/// string literal in every generated language.
///
/// # Errors
///
/// A description of what is wrong.
pub(super) fn check_base_url(url: &str) -> Result<String, String> {
    let invalid = || {
        format!(
            "invalid API base URL {:?}: use http(s)://host[:port][/path] without query, fragment or credentials",
            url.chars().take(200).collect::<String>()
        )
    };
    if url.len() > MAX_BASE_URL_LEN {
        return Err(invalid());
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(invalid)?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let end = v6.find(']').ok_or_else(invalid)?;
        let address = &v6[..end];
        if address.is_empty() || !address.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
            return Err(invalid());
        }
        (address, v6[end + 1..].strip_prefix(':'))
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let host_ok = !host.is_empty()
        && (authority.starts_with('[')
            || host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'));
    let port_ok =
        port.is_none_or(|p| !p.is_empty() && p.len() <= 5 && p.chars().all(|c| c.is_ascii_digit()));
    let path_ok = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-._~/".contains(c));
    if host_ok && port_ok && path_ok && (!authority.starts_with('[') || authority.contains(']')) {
        Ok(url.trim_end_matches('/').to_string())
    } else {
        Err(invalid())
    }
}

const RESERVED: &[&str] = &[
    // Locals and members of the generated clients.
    "self",
    "this",
    "body",
    "query",
    "path",
    "url",
    "headers",
    "request",
    "response",
    "data",
    "ctx",
    "err",
    "req",
    "resp",
    "client",
    "options",
    "params",
    "parts",
    "result",
    "value",
    "payload",
    "base_url",
    "baseUrl",
    "api_key",
    "apiKey",
    "bearer_token",
    "bearerToken",
    "encoded",
    "status",
    "text",
    "task",
    "uri",
    "builder",
    "content",
    "message",
    "request_body",
    "requestBody",
    "envelope",
    "target",
    "reader",
    "raw",
    "problem",
    "items",
    "pairs",
    "item",
    "send",
    "send_request",
    "timeout",
    "json",
    "ok",
    "e",
    "error",
    // Keywords of the target languages (a superset is harmless).
    "abstract",
    "alias",
    "and",
    "as",
    "assert",
    "async",
    "await",
    "base",
    "begin",
    "bool",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "chan",
    "char",
    "checked",
    "class",
    "const",
    "continue",
    "crate",
    "decimal",
    "def",
    "default",
    "defer",
    "defined",
    "del",
    "delegate",
    "delete",
    "do",
    "double",
    "dyn",
    "elif",
    "else",
    "elsif",
    "end",
    "ensure",
    "enum",
    "event",
    "except",
    "explicit",
    "export",
    "extends",
    "extern",
    "false",
    "fallthrough",
    "final",
    "finally",
    "fixed",
    "float",
    "fn",
    "for",
    "foreach",
    "from",
    "func",
    "function",
    "global",
    "go",
    "goto",
    "if",
    "impl",
    "implements",
    "implicit",
    "import",
    "in",
    "instanceof",
    "int",
    "interface",
    "internal",
    "is",
    "lambda",
    "let",
    "lock",
    "long",
    "loop",
    "map",
    "match",
    "mod",
    "module",
    "move",
    "mut",
    "namespace",
    "native",
    "new",
    "next",
    "nil",
    "None",
    "nonlocal",
    "not",
    "null",
    "object",
    "operator",
    "or",
    "out",
    "override",
    "package",
    "params",
    "pass",
    "private",
    "protected",
    "pub",
    "public",
    "raise",
    "range",
    "readonly",
    "redo",
    "ref",
    "rescue",
    "retry",
    "return",
    "sbyte",
    "sealed",
    "select",
    "short",
    "sizeof",
    "static",
    "strictfp",
    "string",
    "struct",
    "super",
    "switch",
    "synchronized",
    "then",
    "throw",
    "throws",
    "trait",
    "transient",
    "true",
    "True",
    "False",
    "try",
    "type",
    "typeof",
    "uint",
    "ulong",
    "undef",
    "unless",
    "unsafe",
    "until",
    "use",
    "ushort",
    "using",
    "var",
    "virtual",
    "void",
    "volatile",
    "when",
    "where",
    "while",
    "with",
    "yield",
];

/// A parameter's name in `language`: the language's case convention, with
/// `_` appended when it would be a keyword or one of the generated code's
/// own names.
pub(super) fn param(name: &str, language: SdkLanguage) -> String {
    let converted = match language {
        SdkLanguage::Python | SdkLanguage::Rust | SdkLanguage::Ruby => snake(name),
        _ => camel(name),
    };
    let converted = if converted.is_empty() {
        "param".to_string()
    } else {
        converted
    };
    if RESERVED.contains(&converted.as_str())
        || converted.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        format!("{converted}_")
    } else {
        converted
    }
}

/// An operation's method name in `language` (escaped like [`param`]).
pub(super) fn method(operation_id: &str, language: SdkLanguage) -> String {
    let converted = match language {
        SdkLanguage::Python | SdkLanguage::Rust | SdkLanguage::Ruby => snake(operation_id),
        SdkLanguage::Go | SdkLanguage::CSharp => pascal(operation_id),
        _ => camel(operation_id),
    };
    if RESERVED.contains(&converted.as_str()) || converted.is_empty() {
        format!("{converted}_op")
    } else {
        converted
    }
}
