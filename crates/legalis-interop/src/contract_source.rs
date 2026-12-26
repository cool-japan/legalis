//! A tokenizer for the sources of smart contracts and the reader of their
//! function declarations, over any number of lines.

use std::collections::{HashMap, HashSet};

/// The language whose comments and declarations are read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Syntax {
    /// `//` and `/* */` comments, `function` declarations.
    Solidity,
    /// `#` comments and `"""` strings, `def` declarations.
    Vyper,
    /// `//` and `/* */` comments, `fun` declarations.
    Fun,
}

#[derive(Clone, Copy)]
struct Token<'s> {
    text: &'s str,
    start: usize,
    end: usize,
}

fn tokens(source: &str, syntax: Syntax) -> Vec<Token<'_>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(c) = source.get(at..).and_then(|rest| rest.chars().next()) {
        let rest = source.get(at..).unwrap_or_default();
        let hash = syntax == Syntax::Vyper;
        let length = if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        } else if (!hash && rest.starts_with("//")) || (hash && c == '#') {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        } else if !hash && rest.starts_with("/*") {
            at += rest.find("*/").map_or(rest.len(), |end| end + 2);
            continue;
        } else if hash && rest.starts_with("\"\"\"") {
            at += rest
                .get(3..)
                .and_then(|r| r.find("\"\"\""))
                .map_or(rest.len(), |end| end + 6);
            continue;
        } else if c == '"' || c == '\'' {
            let mut escaped = false;
            rest.char_indices()
                .skip(1)
                .find(|&(_, next)| {
                    let ends = next == c && !escaped;
                    escaped = next == '\\' && !escaped;
                    ends
                })
                .map_or(rest.len(), |(end, _)| end + 1)
        } else if c.is_alphanumeric() || c == '_' || c == '$' {
            rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(rest.len())
        } else if rest.starts_with("->") || rest.starts_with("::") {
            2
        } else {
            c.len_utf8()
        };
        let end = (at + length).min(source.len());
        found.push(Token {
            text: source.get(at..end).unwrap_or_default(),
            start: at,
            end,
        });
        at = end;
    }
    found
}

/// The tokens as written, with one space where there was any.
fn text(tokens: &[Token<'_>]) -> String {
    let mut out = String::new();
    let mut before = None;
    for token in tokens {
        if before.is_some_and(|end| end < token.start) {
            out.push(' ');
        }
        out.push_str(token.text);
        before = Some(token.end);
    }
    out
}

fn opens(token: &str) -> bool {
    matches!(token, "(" | "[" | "{")
}

fn closes(token: &str) -> bool {
    matches!(token, ")" | "]" | "}")
}

/// For every bracket the index of its partner, whatever its kind; for the
/// other tokens and brackets without one `None`.
fn partners(tokens: &[Token<'_>]) -> Vec<Option<usize>> {
    let mut partners = vec![None; tokens.len()];
    let mut open = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        if opens(token.text) {
            open.push(at);
        } else if closes(token.text)
            && let Some(start) = open.pop()
        {
            for (one, other) in [(start, at), (at, start)] {
                if let Some(partner) = partners.get_mut(one) {
                    *partner = Some(other);
                }
            }
        }
    }
    partners
}

/// The parts of a list, cut at the commas outside brackets and `<>`.
fn list<'t, 's>(tokens: &'t [Token<'s>]) -> Vec<&'t [Token<'s>]> {
    let mut parts = Vec::new();
    let (mut depth, mut from) = (0i32, 0);
    for (at, token) in tokens.iter().enumerate() {
        match token.text {
            "(" | "[" | "{" | "<" => depth += 1,
            ")" | "]" | "}" | ">" => depth -= 1,
            "," if depth <= 0 => {
                parts.push(tokens.get(from..at).unwrap_or_default());
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(tokens.get(from..).unwrap_or_default());
    parts.retain(|p| !p.is_empty());
    parts
}

/// A function declaration.
pub(crate) struct Declaration {
    pub(crate) name: String,
    /// The contract, interface or library around it (Solidity).
    pub(crate) owner: Option<String>,
    /// Name and type of each parameter; a parameter may have no name.
    pub(crate) parameters: Vec<(String, String)>,
    /// What is returned, as written.
    pub(crate) returns: Option<String>,
    /// The words of the header apart from the above, each with its arguments:
    /// visibility, mutability and modifiers.
    pub(crate) header: Vec<String>,
    /// The first argument of every `require` in the body.
    pub(crate) requires: Vec<String>,
    /// The words before the keyword of a Vyper or `fun` declaration:
    /// decorators and access.
    pub(crate) modifiers: Vec<String>,
    /// The line of the keyword, from 0.
    pub(crate) line: usize,
}

const DATA_LOCATIONS: [&str; 3] = ["memory", "calldata", "storage"];

fn parameter(tokens: &[Token<'_>], syntax: Syntax) -> (String, String) {
    // `name: type` (Vyper, Cadence, Move), with a default value or a label.
    if syntax != Syntax::Solidity {
        if let Some(colon) = tokens.iter().position(|t| t.text == ":") {
            let name = tokens.get(colon.wrapping_sub(1)).map_or("", |t| t.text);
            let kind = tokens.get(colon + 1..).unwrap_or_default();
            let end = kind.iter().position(|t| t.text == "=");
            return (
                name.to_string(),
                text(kind.get(..end.unwrap_or(kind.len())).unwrap_or_default()),
            );
        }
        return (String::new(), text(tokens));
    }
    let kept: Vec<Token<'_>> = tokens
        .iter()
        .copied()
        .filter(|t| !DATA_LOCATIONS.contains(&t.text) && t.text != "indexed")
        .collect();
    let named = kept.len() > 1
        && kept.last().is_some_and(|t| {
            t.text.starts_with(|c: char| c.is_alphabetic() || c == '_') && t.text != "payable"
        });
    match kept.split_last() {
        Some((name, kind)) if named => (name.text.to_string(), text(kind)),
        _ => (String::new(), text(&kept)),
    }
}

/// Ids that are given once each, in constant time however many statutes have
/// the same name.
#[derive(Default)]
pub(crate) struct UniqueIds {
    used: HashSet<String>,
    next: HashMap<String, usize>,
}

impl UniqueIds {
    /// The id made of the names of where a statute stands, without the empty
    /// ones; a number is added when another statute has it (same-named
    /// functions).
    pub(crate) fn join(&mut self, parts: &[&str]) -> String {
        let named: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
        let base = named.join("_");
        if self.used.insert(base.clone()) {
            return base;
        }
        let number = self.next.entry(base.clone()).or_insert(2);
        loop {
            let id = format!("{base}_{number}");
            *number += 1;
            if self.used.insert(id.clone()) {
                return id;
            }
        }
    }
}

/// `owner - name`, or the name alone when the source names no owner.
pub(crate) fn title(owner: &str, name: &str) -> String {
    if owner.trim_matches(':').is_empty() {
        name.to_string()
    } else {
        format!("{owner} - {name}")
    }
}

/// The words before the declaration at `at`.
fn modifiers(
    tokens: &[Token<'_>],
    partners: &[Option<usize>],
    mut at: usize,
    syntax: Syntax,
) -> Vec<String> {
    let word = |at: usize| tokens.get(at).map_or("", |t| t.text);
    let mut found = Vec::new();
    while at > 0 {
        // The name of the word, before its arguments if it has any.
        let mut name = at - 1;
        if word(name) == ")" {
            let Some(open) = partners.get(name).copied().flatten() else {
                break;
            };
            name = open.saturating_sub(1);
        }
        let start = match syntax {
            Syntax::Vyper if name > 0 && word(name - 1) == "@" => name - 1,
            Syntax::Fun
                if matches!(
                    word(name),
                    "access"
                        | "pub"
                        | "priv"
                        | "public"
                        | "entry"
                        | "native"
                        | "inline"
                        | "view"
                        | "static"
                ) =>
            {
                name
            }
            _ => break,
        };
        found.push(text(tokens.get(start..at).unwrap_or_default()));
        at = start;
    }
    found.reverse();
    found
}

/// What the reader found in a source.
#[derive(Default)]
pub(crate) struct Declarations {
    /// All function declarations, in order.
    pub(crate) functions: Vec<Declaration>,
    /// The declarations that could not be read: the line, from 0, and the
    /// words of the declaration.
    pub(crate) unreadable: Vec<(usize, String)>,
}

impl Declarations {
    /// Names every declaration that could not be read in `report`.
    pub(crate) fn report_unreadable(&self, report: &mut crate::ConversionReport) {
        for (line, words) in &self.unreadable {
            report.add_unsupported(format!(
                "a function in line {} cannot be read and is not imported: {}",
                line + 1,
                crate::condition_expr::excerpt(words)
            ));
        }
    }
}

/// All function declarations of `source`, in order. A constructor, `receive`
/// and `fallback` of Solidity are declarations of these names.
///
/// Everything between the keyword and the parameters is the name: up to
/// version 0.1.6 this crate wrote the id of a statute there as it was
/// (`function adult-rights()`).
pub(crate) fn read(source: &str, syntax: Syntax) -> Declarations {
    let tokens = tokens(source, syntax);
    let partners = partners(&tokens);
    let partner = |at: usize| {
        partners
            .get(at)
            .copied()
            .flatten()
            .filter(|&other| other > at)
    };
    let keyword = match syntax {
        Syntax::Solidity => "function",
        Syntax::Vyper => "def",
        Syntax::Fun => "fun",
    };
    let word = |at: usize| tokens.get(at).map_or("", |t| t.text);
    let mut found = Declarations::default();
    // The contracts around the position and where each ends.
    let mut owners: Vec<(String, usize)> = Vec::new();
    let mut at = 0;
    let (mut line, mut counted) = (0, 0);
    while at < tokens.len() {
        while owners.last().is_some_and(|&(_, end)| end <= at) {
            owners.pop();
        }
        let here = word(at);
        if syntax == Syntax::Solidity && matches!(here, "contract" | "interface" | "library") {
            let open = (at + 2..tokens.len())
                .find(|&n| matches!(word(n), "{" | ";" | "contract" | "interface" | "library"));
            if let Some(open) = open.filter(|&n| word(n) == "{") {
                let end = partner(open).unwrap_or(tokens.len());
                owners.push((word(at + 1).to_string(), end));
                at = open + 1;
                continue;
            }
        }
        let special = syntax == Syntax::Solidity
            && matches!(here, "constructor" | "receive" | "fallback")
            && word(at + 1) == "(";
        if !special && here != keyword {
            at += 1;
            continue;
        }
        let start = tokens.get(at).map_or(counted, |t| t.start);
        line += source
            .get(counted..start)
            .map_or(0, |s| s.matches('\n').count());
        counted = start;
        // The name: up to the parameters, on the line of the keyword.
        let mut next = at + 1;
        if !special {
            let same_line = |n: usize| {
                let end = tokens.get(n).map_or(start, |t| t.start);
                !source.get(start..end).is_some_and(|s| s.contains('\n'))
            };
            // A name of one word may stand on the next line.
            let ends = |w: &str| matches!(w, "(" | "<" | ")" | "{" | "}" | ";");
            while next < tokens.len()
                && !ends(word(next))
                && word(next) != keyword
                && (next == at + 1 || same_line(next))
            {
                next += 1;
            }
        }
        let name = match tokens.get(at + 1..next) {
            _ if special => here.to_string(),
            Some(name) => text(name),
            None => String::new(),
        };
        // Type parameters.
        if word(next) == "<" && !name.is_empty() {
            let mut depth = 0usize;
            while next < tokens.len() && !matches!(word(next), "{" | ";") && word(next) != keyword {
                match word(next) {
                    "<" => depth += 1,
                    ">" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                next += 1;
                if depth == 0 {
                    break;
                }
            }
        }
        let close = (word(next) == "(").then(|| partner(next)).flatten();
        // `function (uint) external f` is a type and `fun (x: Int) {}` a
        // value; a nameless function of Solidity with a body in a contract is
        // the fallback of old versions.
        if name.is_empty() {
            let body = (syntax == Syntax::Solidity)
                .then(|| {
                    (close.unwrap_or(next) + 1..tokens.len()).find(|&n| {
                        matches!(word(n), "{" | "}" | ";" | "=" | "," | ")") || word(n) == keyword
                    })
                })
                .flatten();
            if close.is_some() && body.is_some_and(|n| word(n) == "{") {
                found
                    .unreadable
                    .push((line, "function without a name".to_string()));
            }
            at += 1;
            continue;
        }
        let Some(close) = close else {
            let words = tokens.get(at..(next + 1).min(tokens.len()));
            found
                .unreadable
                .push((line, text(words.unwrap_or_default())));
            at = next.max(at + 1);
            continue;
        };
        let inside = tokens.get(next + 1..close).unwrap_or_default();
        let mut declaration = Declaration {
            name,
            owner: owners.last().map(|(name, _)| name.clone()),
            parameters: list(inside)
                .into_iter()
                .map(|p| parameter(p, syntax))
                .collect(),
            returns: None,
            header: Vec::new(),
            requires: Vec::new(),
            modifiers: match syntax {
                Syntax::Solidity => Vec::new(),
                _ => modifiers(&tokens, &partners, at, syntax),
            },
            line,
        };
        at = header(&tokens, &partners, close + 1, syntax, &mut declaration);
        if syntax == Syntax::Solidity && word(at) == "{" {
            let end = partner(at).unwrap_or(tokens.len());
            for n in at..end {
                // Another declaration: the braces of this one are not closed.
                if word(n) == keyword && word(n + 1) != "(" {
                    break;
                }
                if word(n) == "require" && word(n + 1) == "(" {
                    let close = partner(n + 1).unwrap_or(n + 1);
                    let arguments = tokens.get(n + 2..close).unwrap_or_default();
                    if let Some(first) = list(arguments).first() {
                        declaration.requires.push(text(first));
                    }
                }
            }
        }
        found.functions.push(declaration);
    }
    found
}

/// The declarations of [`read`] that could be read.
pub(crate) fn declarations(source: &str, syntax: Syntax) -> Vec<Declaration> {
    read(source, syntax).functions
}

/// Reads what follows the parameters, up to the body.
fn header(
    tokens: &[Token<'_>],
    partners: &[Option<usize>],
    mut at: usize,
    syntax: Syntax,
    declaration: &mut Declaration,
) -> usize {
    let word = |at: usize| tokens.get(at).map_or("", |t| t.text);
    let partner = |at: usize| partners.get(at).copied().flatten().filter(|&end| end > at);
    let ends = |w: &str| match syntax {
        Syntax::Vyper => w == ":",
        _ => matches!(w, "{" | ";" | "}"),
    };
    let type_from = |from: usize| {
        let mut end = from;
        let mut depth = 0i32;
        while end < tokens.len() {
            let w = word(end);
            if depth <= 0 && (ends(w) || w == "acquires") {
                break;
            }
            match w {
                "(" | "[" | "<" => depth += 1,
                ")" | "]" | ">" => depth -= 1,
                _ => {}
            }
            end += 1;
        }
        (text(tokens.get(from..end).unwrap_or_default()), end)
    };
    while at < tokens.len() && !ends(word(at)) {
        let here = word(at);
        if here == "->" || (syntax == Syntax::Fun && here == ":") {
            let (returned, end) = type_from(at + 1);
            declaration.returns = Some(returned);
            at = end;
        } else if here == "returns" && word(at + 1) == "(" {
            let close = partner(at + 1).unwrap_or(tokens.len());
            declaration.returns = Some(text(tokens.get(at + 2..close).unwrap_or_default()));
            at = close + 1;
        } else if word(at + 1) == "(" {
            let close = partner(at + 1).unwrap_or(tokens.len() - 1);
            declaration
                .header
                .push(text(tokens.get(at..=close).unwrap_or_default()));
            at = close + 1;
        } else {
            if here != "," {
                declaration.header.push(here.to_string());
            }
            at += 1;
        }
    }
    at
}

const SOLIDITY_WORDS: &str = "abstract address after alias anonymous apply as assembly auto bool \
    break byte bytes calldata case catch constant constructor continue contract copyof default \
    define delete do else emit enum error ether event external fallback false final fixed for from \
    function gwei hex if immutable implements import in indexed inline int interface internal is \
    let library macro mapping match memory minutes hours days weeks years seconds modifier mutable \
    new null of override partial payable pragma private promise public pure receive reference \
    relocatable return returns revert sealed sizeof static storage string struct super supports \
    switch this throw true try type typedef typeof ufixed uint unchecked unicode using var view \
    virtual wei while";

const VYPER_WORDS: &str = "False None True address and as assert async await bool break bytes \
    class constant continue decimal def default del elif else enum event except external finally \
    flag for from global if immutable implements import in indexed init interface internal is \
    lambda log map nonlocal nonpayable not or override pass payable public pure raise return self \
    shared string struct super this throw transient try units uses view while with yield";

const FUN_WORDS: &str = "access account acquires all as assert attach auth break case const \
    contract continue copy create default destroy drop else emit enum entitlement entry event \
    execute false for friend from fun has if import in include init inline interface invariant \
    key let loop mapping match module move mut native nil package phantom post pre prepare priv \
    pub public pub_set remove repeat require resource return script self spec static store struct \
    switch to transaction true try type use var view where while";

fn is_keyword(word: &str, syntax: Syntax) -> bool {
    let words = match syntax {
        Syntax::Solidity => SOLIDITY_WORDS,
        Syntax::Vyper => VYPER_WORDS,
        Syntax::Fun => FUN_WORDS,
    };
    // `uint256`, `bytes32`, `int8`
    let sized = syntax != Syntax::Fun
        && ["uint", "int", "bytes"].iter().any(|kind| {
            word.strip_prefix(kind)
                .is_some_and(|size| size.bytes().all(|b| b.is_ascii_digit()))
        });
    sized || words.split_whitespace().any(|w| w == word)
}

/// Whether `text` is a name in the language, and no word of the language.
pub(crate) fn is_identifier(text: &str, syntax: Syntax) -> bool {
    let start = |c: char| c.is_ascii_alphabetic() || c == '_';
    text.starts_with(start)
        && text.chars().any(|c| c != '_')
        && text
            .chars()
            .all(|c| start(c) || c.is_ascii_digit() || (c == '$' && syntax == Syntax::Solidity))
        && !is_keyword(text, syntax)
}

/// The names of a generated source: valid, and each one given once.
pub(crate) struct Names {
    syntax: Syntax,
    given: UniqueIds,
}

impl Names {
    pub(crate) fn new(syntax: Syntax) -> Self {
        Self {
            syntax,
            given: UniqueIds::default(),
        }
    }

    /// Takes `name` as it is, when no other declaration has it.
    pub(crate) fn reserve(&mut self, name: &str) -> Option<String> {
        self.given
            .used
            .insert(name.to_string())
            .then(|| name.to_string())
    }

    /// `text` as a name of the language that no other declaration of the
    /// source has. A changed name is named in `report`.
    pub(crate) fn name(&mut self, text: &str, report: &mut crate::ConversionReport) -> String {
        let mut name: String = text
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || (c == '$' && self.syntax == Syntax::Solidity) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if name.chars().all(|c| c == '_') {
            name = "statute".to_string();
        }
        if name.starts_with(|c: char| c.is_ascii_digit() || c == '$') {
            name.insert(0, '_');
        }
        if is_keyword(&name, self.syntax) {
            name.push('_');
        }
        let name = self.given.join(&[&name]);
        if name != text {
            report.add_warning(format!(
                "'{}' is no name that the target language allows here; written as '{name}'",
                crate::condition_expr::excerpt(text)
            ));
        }
        name
    }
}

/// Names in `report` the statutes whose parameter `key` is not that of the
/// first one: a source has one contract, and it is named after the first.
pub(crate) fn report_other_values(
    statutes: &[legalis_core::Statute],
    key: &str,
    report: &mut crate::ConversionReport,
) {
    let first = statutes.first().and_then(|s| s.effect.parameters.get(key));
    for statute in statutes {
        let own = statute.effect.parameters.get(key);
        if let Some(own) = own.filter(|own| Some(*own) != first) {
            report.add_unsupported(format!(
                "the {key} '{}' of statute '{}' is not in the output; all statutes are written \
                 into one",
                crate::condition_expr::excerpt(own),
                statute.id
            ));
        }
    }
}

const ID_COMMENT: &str = "@custom:legalis-id ";

/// `id` for a comment line of its own, after the comment marker.
/// [`stated_ids`] reads it back.
pub(crate) fn id_comment(id: &str) -> String {
    let quoted: String = serde_json::Value::from(id)
        .to_string()
        .chars()
        .map(|c| {
            // JSON leaves some characters that end a line.
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                format!("\\u{:04x}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect();
    format!("{ID_COMMENT}{quoted}")
}

/// The id that an [`id_comment`] states for each of the functions, which are
/// declared on `lines` (from 0, ascending).
pub(crate) fn stated_ids(source: &str, lines: &[usize]) -> Vec<Option<String>> {
    let mut found = vec![None; lines.len()];
    let mut stated = None;
    let mut next = 0;
    for (number, line) in source.lines().enumerate() {
        while lines.get(next).is_some_and(|&at| at == number) {
            if let Some(slot) = found.get_mut(next) {
                *slot = stated.take();
            }
            next += 1;
        }
        let comment = line.trim().trim_start_matches(['/', '#']).trim_start();
        if let Some(id) = comment.strip_prefix(ID_COMMENT) {
            stated = serde_json::from_str(id.trim())
                .ok()
                .filter(|id: &String| !id.is_empty());
        }
    }
    found
}

/// `text` as one expression of the language on one line; `None` when it is
/// none, or could end the statement that it is written into.
pub(crate) fn expression(text_of: &str, syntax: Syntax) -> Option<String> {
    let tokens = tokens(text_of, syntax);
    // A comment is no part of an expression.
    let mut end = 0;
    for token in &tokens {
        if !text_of.get(end..token.start)?.trim().is_empty() {
            return None;
        }
        end = token.end;
    }
    if !text_of.get(end..)?.trim().is_empty() {
        return None;
    }
    let partners = partners(&tokens);
    let is_quoted = |t: &str| t.starts_with(['"', '\'']);
    let is_word = |t: &str| t.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$');
    let is_operator = |t: &str| {
        matches!(
            (syntax, t),
            (Syntax::Vyper, "and" | "or" | "not" | "in") | (Syntax::Fun, "as")
        )
    };
    let is_operand = |t: &str| (is_word(t) && !is_operator(t)) || is_quoted(t);
    const UNITS: [&str; 9] = [
        "wei", "gwei", "ether", "seconds", "minutes", "hours", "days", "weeks", "years",
    ];
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        let t = token.text;
        if opens(t) {
            depth += 1;
        } else if closes(t) {
            depth = depth.saturating_sub(1);
        }
        let paired = !(opens(t) || closes(t)) || partners.get(at).copied().flatten().is_some();
        let same_kind = |a: &str, b: &str| matches!((a, b), ("(", ")") | ("[", "]"));
        let matches_kind = !opens(t)
            || partners
                .get(at)
                .copied()
                .flatten()
                .and_then(|close| tokens.get(close))
                .is_some_and(|close| same_kind(t, close.text));
        let whole_string = !is_quoted(t)
            || (t.len() > 1 && t.ends_with(t.get(..1)?) && !t.chars().any(char::is_control));
        let forbidden = matches!(t, "{" | "}" | ";" | "\\" | "#" | "@" | "`")
            || (t == "," && depth == 0)
            || (t == "=" && is_assignment(&tokens, at));
        let fits = tokens.get(at + 1).is_none_or(|next| {
            let unit = t.starts_with(|c: char| c.is_ascii_digit()) && UNITS.contains(&next.text);
            let new = syntax == Syntax::Solidity && t == "new";
            !(is_operand(t) && is_operand(next.text)) || unit || new
        });
        if !(paired && matches_kind && whole_string && fits) || forbidden {
            return None;
        }
    }
    let first = tokens.first()?.text;
    let last = tokens.last()?.text;
    let starts = is_word(first) || is_quoted(first) || matches!(first, "(" | "[" | "!" | "-" | "~");
    let starts = starts || (syntax == Syntax::Fun && matches!(first, "*" | "&"));
    (starts && (is_operand(last) || matches!(last, ")" | "]"))).then(|| text(&tokens))
}

/// Whether the `=` at `at` is not a part of `==`, `!=`, `<=`, `>=` or `=>`.
fn is_assignment(tokens: &[Token<'_>], at: usize) -> bool {
    let joined = |a: Option<&Token<'_>>, b: Option<&Token<'_>>, of: &[&str]| matches!((a, b), (Some(a), Some(b)) if a.end == b.start && of.contains(&a.text) );
    let here = tokens.get(at);
    let before = at.checked_sub(1).and_then(|n| tokens.get(n));
    let after = tokens.get(at + 1);
    let second = joined(before, here, &["=", "!", "<", ">"]);
    let first = joined(here, after, &["="]) && after.is_some_and(|t| t.text == "=");
    !(second || first)
}

/// `text` when it is a name with arguments perhaps, as a modifier of
/// Solidity or a decorator of Vyper (after its `@`).
pub(crate) fn call(text_of: &str, syntax: Syntax) -> Option<String> {
    let written = expression(text_of, syntax)?;
    let (name, arguments) = match written.split_once('(') {
        Some((name, rest)) => (name.trim_end(), Some(rest)),
        None => (written.as_str(), None),
    };
    // One pair of brackets, up to the end.
    let one = arguments.is_none_or(|_| {
        let tokens = tokens(&written, syntax);
        let open = tokens.iter().position(|t| t.text == "(");
        let close = open.and_then(|open| partners(&tokens).get(open).copied().flatten());
        close.is_some_and(|close| close + 1 == tokens.len())
    });
    (one && is_identifier(name, syntax)).then_some(written)
}

/// The parameters of a function as an importer keeps them (`uint256 amount`
/// or `amount: u64`, with commas), written for the header of a function;
/// `None` when they are not that.
pub(crate) fn parameter_list(text_of: &str, syntax: Syntax) -> Option<String> {
    let tokens = tokens(text_of, syntax);
    let covered = tokens.iter().map(|t| t.end - t.start).sum::<usize>();
    let written = text_of
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(char::len_utf8);
    // Comments are left out by the tokenizer, and strings are no types.
    if covered != written.sum::<usize>() {
        return None;
    }
    let partners = partners(&tokens);
    let mut parts = Vec::new();
    for part in list(&tokens) {
        let (name, kind) = parameter(part, syntax);
        parts.push(if syntax == Syntax::Solidity {
            let kind = solidity_type(&kind)?;
            match name.as_str() {
                "" => kind,
                name if is_identifier(name, syntax) => format!("{kind} {name}"),
                _ => return None,
            }
        } else {
            let plain = |c: char| {
                c.is_ascii_alphanumeric()
                    || matches!(c, '_' | ':' | '&' | '<' | '>' | '[' | ']')
                    || matches!(c, ',' | ' ' | '@' | '?' | '{' | '}' | '(' | ')')
            };
            let word = |c: char| c.is_ascii_alphanumeric();
            if !is_identifier(&name, syntax) || !kind.chars().all(plain) || !kind.contains(word) {
                return None;
            }
            format!("{name}: {kind}")
        });
    }
    let whole = tokens
        .iter()
        .zip(&partners)
        .all(|(t, partner)| !(opens(t.text) || closes(t.text)) || partner.is_some());
    whole.then(|| parts.join(", "))
}

/// A type of Solidity that is known without its declaration, with the data
/// location that a parameter needs.
fn solidity_type(kind: &str) -> Option<String> {
    let (base, arrays) = kind.split_at(kind.find('[').unwrap_or(kind.len()));
    let number = |text: &str, step: usize, most: usize| {
        text.is_empty()
            || (!text.starts_with('0')
                && text
                    .parse::<usize>()
                    .is_ok_and(|n| n <= most && n % step == 0))
    };
    let base = base.trim();
    let reference = matches!(base, "string" | "bytes");
    let known = reference
        || matches!(base, "bool" | "address" | "address payable")
        || base.strip_prefix("uint").is_some_and(|n| number(n, 8, 256))
        || base.strip_prefix("int").is_some_and(|n| number(n, 8, 256))
        || base.strip_prefix("bytes").is_some_and(|n| number(n, 1, 32));
    let mut rest = arrays;
    while let Some(inner) = rest.strip_prefix('[') {
        let (size, after) = inner.split_once(']')?;
        if !size.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        rest = after;
    }
    if !known || !rest.is_empty() {
        return None;
    }
    let location = if reference || !arrays.is_empty() {
        " memory"
    } else {
        ""
    };
    Some(format!("{base}{arrays}{location}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_strings_do_not_declare() {
        let source = "// function a()\n/* function b() */ string s = \"function c()\"; \
                      contract C { function d(uint x, mapping(a => b) calldata) external onlyOwner(1, 2) {\
                      require(x > (1 + 2), \"no\"); } }";
        let found = declarations(source, Syntax::Solidity);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].owner.as_deref(), Some("C"));
        assert_eq!(found[0].parameters[0], ("x".into(), "uint".into()));
        assert_eq!(
            found[0].parameters[1],
            (String::new(), "mapping(a => b)".into())
        );
        assert_eq!(found[0].header, ["external", "onlyOwner(1, 2)"]);
        assert_eq!(found[0].requires, ["x > (1 + 2)"]);
    }

    #[test]
    fn vyper_and_fun_headers() {
        let vyper = declarations(
            "@external\ndef f(\n  a: uint256 = 1, # x\n  b: address\n) -> bool:\n  pass",
            Syntax::Vyper,
        );
        assert_eq!(vyper[0].parameters.len(), 2);
        assert_eq!(vyper[0].parameters[0], ("a".into(), "uint256".into()));
        assert_eq!(vyper[0].returns.as_deref(), Some("bool"));
        let fun = declarations(
            "public entry fun m<T>(a: &signer): u64 acquires X, Y {}",
            Syntax::Fun,
        );
        assert_eq!(fun[0].returns.as_deref(), Some("u64"));
        assert_eq!(fun[0].header, ["acquires", "X", "Y"]);
    }

    #[test]
    fn modifiers_and_lines() {
        let fun = declarations(
            "// fun x\naccess(all) view fun a() {}\n  public(friend) entry fun b() {}",
            Syntax::Fun,
        );
        assert_eq!(fun[0].modifiers, ["access(all)", "view"]);
        assert_eq!(fun[1].modifiers, ["public(friend)", "entry"]);
        assert_eq!((fun[0].line, fun[1].line), (1, 2));
        let vyper = declarations(
            "x: uint256\n@external\n@nonreentrant(\"l\")\ndef f():\n  pass",
            Syntax::Vyper,
        );
        assert_eq!(vyper[0].modifiers, ["@external", "@nonreentrant(\"l\")"]);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            cases: 2000,
            failure_persistence: None,
            rng_seed: proptest::test_runner::RngSeed::Fixed(11),
            ..Default::default()
        })]

        #[test]
        fn no_source_panics(source in "(function |def |fun |contract |[(){}<>\\[\\],:;\"'#/* \\n]|[a-z]|é){0,60}") {
            for syntax in [Syntax::Solidity, Syntax::Vyper, Syntax::Fun] {
                declarations(&source, syntax);
            }
        }
    }
}
